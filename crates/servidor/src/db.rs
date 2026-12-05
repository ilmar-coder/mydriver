//! Banco SQLite: pacotes, INFs, modelos, Hardware IDs, arquivos e a fila
//! de ingestão.

use anyhow::Result;
use mydriver_comum::{Aplicativo, Arch, ArquivoPacote, Assinatura, ManifestoPacote, ModeloPacote};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use std::path::Path;

const VERSAO_ESQUEMA: i64 = 4;

const ESQUEMA: &str = r#"
CREATE TABLE IF NOT EXISTS pacote(
    id TEXT PRIMARY KEY,
    fabricante TEXT NOT NULL,
    fabricante_canon TEXT NOT NULL,
    provedor TEXT,
    classe TEXT,
    versao TEXT,
    data TEXT,
    assinatura TEXT NOT NULL,
    assinante TEXT,
    completo INTEGER NOT NULL,
    faltando INTEGER NOT NULL DEFAULT 0,
    archs_ok TEXT,
    modo TEXT NOT NULL,
    tamanho INTEGER NOT NULL,
    n_arquivos INTEGER NOT NULL,
    origem TEXT,
    ingestao_id INTEGER,
    criado_em TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS pacote_fab ON pacote(fabricante_canon);

CREATE TABLE IF NOT EXISTS inf(
    id INTEGER PRIMARY KEY,
    pacote_id TEXT NOT NULL REFERENCES pacote(id) ON DELETE CASCADE,
    caminho TEXT NOT NULL,
    classe TEXT,
    provedor TEXT,
    versao TEXT,
    data TEXT
);
CREATE INDEX IF NOT EXISTS inf_pacote ON inf(pacote_id);

CREATE TABLE IF NOT EXISTS modelo(
    id INTEGER PRIMARY KEY,
    pacote_id TEXT NOT NULL REFERENCES pacote(id) ON DELETE CASCADE,
    inf_id INTEGER NOT NULL REFERENCES inf(id) ON DELETE CASCADE,
    fabricante TEXT NOT NULL,
    fabricante_canon TEXT NOT NULL,
    nome TEXT NOT NULL,
    nome_norm TEXT NOT NULL,
    arch TEXT NOT NULL,
    secao TEXT NOT NULL,
    universal INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS modelo_pacote ON modelo(pacote_id);
CREATE INDEX IF NOT EXISTS modelo_fab ON modelo(fabricante_canon);
CREATE INDEX IF NOT EXISTS modelo_nome ON modelo(nome_norm);

CREATE TABLE IF NOT EXISTS hwid(
    modelo_id INTEGER NOT NULL REFERENCES modelo(id) ON DELETE CASCADE,
    valor TEXT NOT NULL,
    chave TEXT NOT NULL,
    sem_crc TEXT NOT NULL,
    prefixo TEXT NOT NULL,
    tipo INTEGER NOT NULL  -- 0 = hardware id, 1 = compatible id
);
CREATE INDEX IF NOT EXISTS hwid_modelo ON hwid(modelo_id);
CREATE INDEX IF NOT EXISTS hwid_chave ON hwid(chave);
CREATE INDEX IF NOT EXISTS hwid_prefixo ON hwid(prefixo);

CREATE TABLE IF NOT EXISTS arquivo(
    pacote_id TEXT NOT NULL REFERENCES pacote(id) ON DELETE CASCADE,
    caminho TEXT NOT NULL,
    sha256 TEXT NOT NULL,
    tamanho INTEGER NOT NULL,
    PRIMARY KEY(pacote_id, caminho)
);
CREATE INDEX IF NOT EXISTS arquivo_sha ON arquivo(sha256);

CREATE TABLE IF NOT EXISTS blob(
    sha256 TEXT PRIMARY KEY,
    tamanho INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS ingestao(
    id INTEGER PRIMARY KEY,
    origem TEXT NOT NULL,
    status TEXT NOT NULL,       -- pendente | processando | ok | erro
    criado_em TEXT NOT NULL,
    inicio TEXT,
    fim TEXT,
    relatorio TEXT,
    log TEXT
);
CREATE INDEX IF NOT EXISTS ingestao_status ON ingestao(status);

CREATE TABLE IF NOT EXISTS aplicativo(
    sha256 TEXT PRIMARY KEY,
    fabricante TEXT NOT NULL,
    fabricante_canon TEXT NOT NULL,
    nome TEXT NOT NULL,
    versao TEXT,
    descricao TEXT,
    arquivo TEXT NOT NULL,
    tamanho INTEGER NOT NULL,
    criado_em TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS aplicativo_fab ON aplicativo(fabricante_canon);

-- senhas que já abriram algum compactado; tentadas nos próximos
CREATE TABLE IF NOT EXISTS senha(
    valor TEXT PRIMARY KEY,
    criado_em TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS nao_encontrado(
    id INTEGER PRIMARY KEY,
    quando TEXT NOT NULL,
    dados TEXT NOT NULL
);
"#;

pub fn agora() -> String {
    chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
}

pub fn abrir(caminho: &Path) -> Result<Connection> {
    let conn = Connection::open(caminho)?;
    conn.busy_timeout(std::time::Duration::from_secs(30))?;
    conn.execute_batch(
        "PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON; PRAGMA synchronous=NORMAL;",
    )?;
    let v: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if v < VERSAO_ESQUEMA {
        conn.execute_batch(ESQUEMA)?;
        // v3: senha do envio e onde o original ficou guardado (falhas/)
        for (col, tipo) in [("senha", "TEXT"), ("guardado", "TEXT")] {
            let tem = conn
                .prepare("SELECT 1 FROM pragma_table_info('ingestao') WHERE name=?1")?
                .exists([col])?;
            if !tem {
                conn.execute_batch(&format!("ALTER TABLE ingestao ADD COLUMN {col} {tipo}"))?;
            }
        }
        // v4: em quais arquiteturas o pacote tem tudo que precisa
        let tem = conn.prepare("SELECT 1 FROM pragma_table_info('pacote') WHERE name='archs_ok'")?.exists([])?;
        if !tem {
            conn.execute_batch("ALTER TABLE pacote ADD COLUMN archs_ok TEXT")?;
        }
        conn.execute_batch(&format!("PRAGMA user_version={VERSAO_ESQUEMA}"))?;
    }
    atualizar_marcas(&conn)?;
    Ok(conn)
}

// ------------------------------------------------------------------ pacotes

/// Quando a tabela de marcas (`mydriver_comum`) muda, recalcula a marca
/// canônica do que já está guardado: "Eastman Kodak Company" e "KODAK"
/// passam a ser a mesma marca no catálogo e na busca.
fn atualizar_marcas(conn: &Connection) -> Result<()> {
    conn.execute_batch("CREATE TABLE IF NOT EXISTS meta(chave TEXT PRIMARY KEY, valor TEXT NOT NULL)")?;
    let atual = mydriver_comum::VERSAO_FABRICANTES.to_string();
    let gravada: Option<String> = conn
        .query_row("SELECT valor FROM meta WHERE chave='versao_fabricantes'", [], |r| r.get(0))
        .optional()?;
    if gravada.as_deref() == Some(atual.as_str()) {
        return Ok(());
    }
    let n = renormalizar_marcas(conn)?;
    conn.execute(
        "INSERT INTO meta(chave, valor) VALUES ('versao_fabricantes', ?1)
         ON CONFLICT(chave) DO UPDATE SET valor=?1",
        [&atual],
    )?;
    if n > 0 {
        tracing::info!("marcas recalculadas: {n} nome(s) de fabricante mudaram de grupo");
    }
    Ok(())
}

/// Recalcula `fabricante_canon` em modelos, pacotes e aplicativos. Devolve
/// quantos nomes de fabricante mudaram de grupo.
pub fn renormalizar_marcas(conn: &Connection) -> Result<usize> {
    let mut mudaram = 0;
    for tabela in ["modelo", "pacote", "aplicativo"] {
        let mut st = conn.prepare(&format!("SELECT DISTINCT fabricante, fabricante_canon FROM {tabela}"))?;
        let pares: Vec<(String, String)> =
            st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
        for (fab, canon) in pares {
            let novo = mydriver_comum::normalizar_fabricante(&fab);
            if novo != canon {
                conn.execute(
                    &format!("UPDATE {tabela} SET fabricante_canon=?1 WHERE fabricante=?2 AND fabricante_canon=?3"),
                    params![novo, fab, canon],
                )?;
                mudaram += 1;
            }
        }
    }
    Ok(mudaram)
}

pub fn pacote_existe(conn: &Connection, id: &str) -> Result<bool> {
    Ok(conn
        .query_row("SELECT 1 FROM pacote WHERE id=?1", [id], |_| Ok(()))
        .optional()?
        .is_some())
}

pub fn blob_existe(conn: &Connection, sha: &str) -> Result<bool> {
    Ok(conn
        .query_row("SELECT 1 FROM blob WHERE sha256=?1", [sha], |_| Ok(()))
        .optional()?
        .is_some())
}

pub fn manifesto(conn: &Connection, id: &str) -> Result<Option<ManifestoPacote>> {
    let base = conn
        .query_row(
            "SELECT id, fabricante, provedor, classe, versao, data, assinatura, assinante, completo,
                    faltando, modo, tamanho
             FROM pacote WHERE id=?1",
            [id],
            |r| {
                Ok(ManifestoPacote {
                    id: r.get(0)?,
                    fabricante: r.get(1)?,
                    provedor: r.get(2)?,
                    classe: r.get(3)?,
                    versao: r.get(4)?,
                    data: r.get(5)?,
                    assinatura: Assinatura::de_str(&r.get::<_, String>(6)?),
                    assinante: r.get(7)?,
                    completo: r.get(8)?,
                    faltando: r.get(9)?,
                    modo: r.get(10)?,
                    tamanho: r.get::<_, i64>(11)? as u64,
                    infs: vec![],
                    modelos: vec![],
                    arquivos: vec![],
                })
            },
        )
        .optional()?;
    let Some(mut m) = base else { return Ok(None) };

    let mut st = conn.prepare("SELECT caminho FROM inf WHERE pacote_id=?1 ORDER BY caminho")?;
    m.infs = st.query_map([id], |r| r.get(0))?.collect::<Result<_, _>>()?;

    let mut st = conn.prepare(
        "SELECT m.id, m.nome, m.fabricante, m.arch, m.secao, i.caminho
         FROM modelo m JOIN inf i ON i.id=m.inf_id WHERE m.pacote_id=?1 ORDER BY m.nome, m.arch",
    )?;
    let linhas: Vec<(i64, String, String, String, String, String)> = st
        .query_map([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))?
        .collect::<Result<_, _>>()?;
    let mut st_h = conn.prepare("SELECT valor, tipo FROM hwid WHERE modelo_id=?1")?;
    for (mid, nome, fab, arch, secao, inf) in linhas {
        let mut hw = vec![];
        let mut compat = vec![];
        for x in st_h.query_map([mid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))? {
            let (v, t) = x?;
            if t == 0 {
                hw.push(v)
            } else {
                compat.push(v)
            }
        }
        m.modelos.push(ModeloPacote {
            nome,
            fabricante: fab,
            arch: Arch::de_str(&arch).unwrap_or(Arch::X86),
            secao,
            inf,
            hardware_ids: hw,
            compatible_ids: compat,
        });
    }

    let mut st = conn.prepare("SELECT caminho, sha256, tamanho FROM arquivo WHERE pacote_id=?1 ORDER BY caminho")?;
    m.arquivos = st
        .query_map([id], |r| {
            Ok(ArquivoPacote { caminho: r.get(0)?, sha256: r.get(1)?, tamanho: r.get::<_, i64>(2)? as u64 })
        })?
        .collect::<Result<_, _>>()?;
    Ok(Some(m))
}

/// Remove o pacote (os arquivos ficam até rodar `limpar`).
pub fn remover_pacote(conn: &Connection, id: &str) -> Result<bool> {
    Ok(conn.execute("DELETE FROM pacote WHERE id=?1", [id])? > 0)
}

/// Arquivos guardados que nenhum pacote usa mais.
pub fn blobs_orfaos(conn: &Connection) -> Result<Vec<String>> {
    let mut st = conn.prepare(
        "SELECT b.sha256 FROM blob b WHERE NOT EXISTS (SELECT 1 FROM arquivo a WHERE a.sha256=b.sha256)
           AND NOT EXISTS (SELECT 1 FROM aplicativo x WHERE x.sha256=b.sha256)",
    )?;
    let v = st.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
    Ok(v)
}

pub fn remover_blob(conn: &Connection, sha: &str) -> Result<()> {
    conn.execute("DELETE FROM blob WHERE sha256=?1", [sha])?;
    Ok(())
}

// ------------------------------------------------------------------ estatísticas

#[derive(Debug, Serialize)]
pub struct Estatisticas {
    pub pacotes: i64,
    pub modelos: i64,
    pub modelos_distintos: i64,
    pub hardware_ids: i64,
    pub arquivos: i64,
    pub bytes_guardados: i64,
    pub bytes_logicos: i64,
    pub por_fabricante: Vec<(String, i64)>,
    pub por_assinatura: Vec<(String, i64)>,
    pub incompletos: i64,
    pub fila_pendente: i64,
}

pub fn estatisticas(conn: &Connection) -> Result<Estatisticas> {
    let n = |sql: &str| -> Result<i64> { Ok(conn.query_row(sql, [], |r| r.get(0))?) };
    let grupos = |sql: &str| -> Result<Vec<(String, i64)>> {
        let mut st = conn.prepare(sql)?;
        let v = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
        Ok(v)
    };
    Ok(Estatisticas {
        pacotes: n("SELECT count(*) FROM pacote")?,
        modelos: n("SELECT count(*) FROM modelo")?,
        modelos_distintos: n("SELECT count(DISTINCT fabricante_canon || '|' || nome_norm) FROM modelo")?,
        hardware_ids: n("SELECT count(DISTINCT chave) FROM hwid")?,
        arquivos: n("SELECT count(*) FROM blob")?,
        bytes_guardados: n("SELECT coalesce(sum(tamanho),0) FROM blob")?,
        bytes_logicos: n("SELECT coalesce(sum(tamanho),0) FROM pacote")?,
        por_fabricante: grupos(
            "SELECT fabricante_canon, count(*) c FROM pacote GROUP BY 1 ORDER BY c DESC LIMIT 30",
        )?,
        por_assinatura: grupos("SELECT assinatura, count(*) FROM pacote GROUP BY 1 ORDER BY 2 DESC")?,
        incompletos: n("SELECT count(*) FROM pacote WHERE completo=0")?,
        fila_pendente: n("SELECT count(*) FROM ingestao WHERE status IN ('pendente','processando')")?,
    })
}

// ------------------------------------------------------------------ busca textual

#[derive(Debug, Serialize)]
pub struct ResultadoTexto {
    pub pacote_id: String,
    pub modelo: String,
    pub fabricante: String,
    pub arch: String,
    /// Classe do .inf: Printer (impressora), Image (scanner)...
    pub classe: Option<String>,
    pub versao: Option<String>,
    pub data: Option<String>,
    pub assinatura: String,
}

/// Busca simples por nome (painel web).
/// Busca por texto: uma linha por modelo em cada pacote, com as
/// arquiteturas juntas ("amd64, arm64"), em vez de uma por entrada do .inf.
pub fn buscar_texto(conn: &Connection, q: &str, limite: usize) -> Result<Vec<ResultadoTexto>> {
    let mut sql = String::from(
        "SELECT m.pacote_id, min(m.nome), min(m.fabricante), group_concat(DISTINCT m.arch), p.versao, p.data, p.assinatura, p.classe
         FROM modelo m JOIN pacote p ON p.id=m.pacote_id WHERE 1=1",
    );
    let termos: Vec<String> = q
        .split_whitespace()
        .map(|t| t.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase())
        .filter(|t| !t.is_empty())
        .collect();
    let mut params: Vec<String> = Vec::new();
    for t in &termos {
        params.push(format!("%{t}%"));
        let i = params.len();
        sql.push_str(&format!(
            " AND (lower(m.nome) LIKE ?{i} OR m.nome_norm LIKE ?{i} OR m.fabricante_canon LIKE ?{i})"
        ));
    }
    sql.push_str(&format!(
        " GROUP BY m.pacote_id, m.nome_norm ORDER BY min(m.nome), p.data DESC LIMIT {}",
        limite.min(500)
    ));
    let mut st = conn.prepare(&sql)?;
    let v = st
        .query_map(rusqlite::params_from_iter(params.iter()), |r| {
            Ok(ResultadoTexto {
                pacote_id: r.get(0)?,
                modelo: r.get(1)?,
                fabricante: r.get(2)?,
                arch: ordenar_archs(&r.get::<_, String>(3)?),
                classe: r.get(7)?,
                versao: r.get(4)?,
                data: r.get(5)?,
                assinatura: r.get(6)?,
            })
        })?
        .collect::<Result<_, _>>()?;
    Ok(v)
}

fn ordenar_archs(s: &str) -> String {
    let mut v: Vec<&str> = s.split(',').map(str::trim).filter(|a| !a.is_empty()).collect();
    let ordem = |a: &str| ["amd64", "x86", "arm64", "ia64"].iter().position(|x| *x == a).unwrap_or(9);
    v.sort_by_key(|a| ordem(a));
    v.dedup();
    v.join(", ")
}

// ------------------------------------------------------------------ catálogo

#[derive(Debug, Serialize)]
pub struct FabricanteCatalogo {
    /// Chave para pedir os modelos (`?fabricante=`).
    pub chave: String,
    /// Nome como aparece nos drivers (o mais comum).
    pub fabricante: String,
    pub modelos: i64,
    pub pacotes: i64,
}

/// Fabricantes da biblioteca, com quantos modelos distintos cada um tem.
pub fn catalogo_fabricantes(conn: &Connection) -> Result<Vec<FabricanteCatalogo>> {
    let mut st = conn.prepare(
        "SELECT m.fabricante_canon,
                (SELECT x.fabricante FROM modelo x WHERE x.fabricante_canon=m.fabricante_canon
                 GROUP BY x.fabricante ORDER BY count(*) DESC, x.fabricante LIMIT 1),
                count(DISTINCT m.nome_norm || '|' || coalesce(p.classe, '')), count(DISTINCT m.pacote_id)
         FROM modelo m JOIN pacote p ON p.id=m.pacote_id GROUP BY 1 ORDER BY 2 COLLATE NOCASE",
    )?;
    let v = st
        .query_map([], |r| {
            Ok(FabricanteCatalogo { chave: r.get(0)?, fabricante: r.get(1)?, modelos: r.get(2)?, pacotes: r.get(3)? })
        })?
        .collect::<Result<_, _>>()?;
    Ok(v)
}

#[derive(Debug, Serialize)]
pub struct ModeloCatalogo {
    pub modelo: String,
    pub classe: Option<String>,
    pub arch: String,
    pub versao: Option<String>,
    pub data: Option<String>,
    pub assinatura: String,
    pub pacotes: i64,
    pub universal: bool,
}

/// Modelos distintos de um fabricante, com as arquiteturas e o driver mais novo.
pub fn catalogo_modelos(conn: &Connection, fabricante_canon: &str) -> Result<Vec<ModeloCatalogo>> {
    let mut st = conn.prepare(
        "SELECT min(m.nome), group_concat(DISTINCT m.arch), max(p.versao), max(p.data),
                CASE max(CASE p.assinatura WHEN 'whql' THEN 2 WHEN 'fabricante' THEN 1 ELSE 0 END)
                  WHEN 2 THEN 'whql' WHEN 1 THEN 'fabricante' ELSE 'ausente' END,
                count(DISTINCT m.pacote_id), max(m.universal), p.classe
         FROM modelo m JOIN pacote p ON p.id=m.pacote_id
         WHERE m.fabricante_canon=?1 GROUP BY m.nome_norm, p.classe ORDER BY min(m.nome), p.classe DESC",
    )?;
    let v = st
        .query_map([fabricante_canon], |r| {
            Ok(ModeloCatalogo {
                modelo: r.get(0)?,
                classe: r.get(7)?,
                arch: ordenar_archs(&r.get::<_, String>(1)?),
                versao: r.get(2)?,
                data: r.get(3)?,
                assinatura: r.get(4)?,
                pacotes: r.get(5)?,
                universal: r.get::<_, i64>(6)? != 0,
            })
        })?
        .collect::<Result<_, _>>()?;
    Ok(v)
}

// ------------------------------------------------------------------ aplicativos

pub fn salvar_aplicativo(conn: &Connection, a: &Aplicativo) -> Result<()> {
    conn.execute(
        "INSERT OR IGNORE INTO blob(sha256, tamanho) VALUES (?1,?2)",
        params![a.sha256, a.tamanho as i64],
    )?;
    conn.execute(
        "INSERT INTO aplicativo(sha256, fabricante, fabricante_canon, nome, versao, descricao, arquivo, tamanho, criado_em)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)
         ON CONFLICT(sha256) DO UPDATE SET fabricante=?2, fabricante_canon=?3, nome=?4, versao=?5,
             descricao=?6, arquivo=?7",
        params![
            a.sha256, a.fabricante, a.fabricante_canon, a.nome, a.versao, a.descricao, a.arquivo,
            a.tamanho as i64, a.criado_em
        ],
    )?;
    Ok(())
}

/// Aplicativos de uma marca (canônica), ou todos.
pub fn aplicativos(conn: &Connection, fabricante_canon: Option<&str>) -> Result<Vec<Aplicativo>> {
    let mut st = conn.prepare(
        "SELECT sha256, fabricante, fabricante_canon, nome, versao, descricao, arquivo, tamanho, criado_em
         FROM aplicativo WHERE ?1 IS NULL OR fabricante_canon=?1
         ORDER BY fabricante COLLATE NOCASE, nome COLLATE NOCASE, criado_em DESC",
    )?;
    let v = st
        .query_map([fabricante_canon], |r| {
            Ok(Aplicativo {
                sha256: r.get(0)?,
                fabricante: r.get(1)?,
                fabricante_canon: r.get(2)?,
                nome: r.get(3)?,
                versao: r.get(4)?,
                descricao: r.get(5)?,
                arquivo: r.get(6)?,
                tamanho: r.get::<_, i64>(7)? as u64,
                criado_em: r.get(8)?,
            })
        })?
        .collect::<Result<_, _>>()?;
    Ok(v)
}

pub fn aplicativo(conn: &Connection, sha: &str) -> Result<Option<Aplicativo>> {
    Ok(aplicativos(conn, None)?.into_iter().find(|a| a.sha256 == sha))
}

/// Remove o aplicativo; o arquivo sai junto se nenhum pacote o usa.
/// Devolve se o arquivo guardado também pode ser apagado.
pub fn remover_aplicativo(conn: &Connection, sha: &str) -> Result<Option<bool>> {
    if conn.execute("DELETE FROM aplicativo WHERE sha256=?1", [sha])? == 0 {
        return Ok(None);
    }
    let usado = conn
        .query_row("SELECT 1 FROM arquivo WHERE sha256=?1", [sha], |_| Ok(()))
        .optional()?
        .is_some();
    if !usado {
        remover_blob(conn, sha)?;
    }
    Ok(Some(!usado))
}

/// Nome da marca como aparece nos drivers (o mais comum), se já houver algum.
pub fn nome_fabricante(conn: &Connection, canon: &str) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT fabricante FROM (
                SELECT fabricante, count(*) c FROM modelo WHERE fabricante_canon=?1 GROUP BY 1
                UNION ALL SELECT fabricante, 0 FROM aplicativo WHERE fabricante_canon=?1
             ) GROUP BY fabricante ORDER BY sum(c) DESC, fabricante LIMIT 1",
            [canon],
            |r| r.get(0),
        )
        .optional()?)
}

// ------------------------------------------------------------------ fila de ingestão

#[derive(Debug, Serialize)]
pub struct Ingestao {
    pub id: i64,
    pub origem: String,
    pub status: String,
    pub criado_em: String,
    pub inicio: Option<String>,
    pub fim: Option<String>,
    pub relatorio: Option<serde_json::Value>,
    pub log: Option<String>,
}

pub fn enfileirar(conn: &Connection, origem: &str) -> Result<i64> {
    conn.execute(
        "INSERT INTO ingestao(origem, status, criado_em) VALUES (?1, 'pendente', ?2)",
        params![origem, agora()],
    )?;
    Ok(conn.last_insert_rowid())
}

/// Põe na fila com a senha informada no envio (para compactados protegidos).
pub fn enfileirar_com_senha(conn: &Connection, origem: &str, senha: Option<&str>) -> Result<i64> {
    let id = enfileirar(conn, origem)?;
    if let Some(s) = senha.map(str::trim).filter(|s| !s.is_empty()) {
        conn.execute("UPDATE ingestao SET senha=?2 WHERE id=?1", params![id, s])?;
    }
    Ok(id)
}

pub fn senha_da_ingestao(conn: &Connection, id: i64) -> Result<Option<String>> {
    Ok(conn
        .query_row("SELECT senha FROM ingestao WHERE id=?1", [id], |r| r.get::<_, Option<String>>(0))
        .optional()?
        .flatten())
}

/// Onde o original de uma ingestão com falha ficou guardado.
pub fn guardado_da_ingestao(conn: &Connection, id: i64) -> Result<Option<String>> {
    Ok(conn
        .query_row("SELECT guardado FROM ingestao WHERE id=?1", [id], |r| r.get::<_, Option<String>>(0))
        .optional()?
        .flatten())
}

pub fn marcar_guardado(conn: &Connection, id: i64, caminho: Option<&str>) -> Result<()> {
    conn.execute("UPDATE ingestao SET guardado=?2 WHERE id=?1", params![id, caminho])?;
    Ok(())
}

pub fn senhas_conhecidas(conn: &Connection) -> Result<Vec<String>> {
    let mut st = conn.prepare("SELECT valor FROM senha ORDER BY criado_em DESC")?;
    let v = st.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
    Ok(v)
}

pub fn guardar_senha(conn: &Connection, s: &str) -> Result<()> {
    conn.execute("INSERT OR IGNORE INTO senha(valor, criado_em) VALUES (?1, ?2)", params![s, agora()])?;
    Ok(())
}

pub fn ja_na_fila(conn: &Connection, origem: &str) -> Result<bool> {
    Ok(conn
        .query_row(
            "SELECT 1 FROM ingestao WHERE origem=?1 AND status IN ('pendente','processando')",
            [origem],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

pub fn proxima_ingestao(conn: &Connection) -> Result<Option<(i64, String)>> {
    Ok(conn
        .query_row(
            "SELECT id, origem FROM ingestao WHERE status='pendente' ORDER BY id LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?)
}

/// Depois de uma queda do servidor, o que estava em andamento volta para a fila.
pub fn reiniciar_interrompidas(conn: &Connection) -> Result<()> {
    conn.execute("UPDATE ingestao SET status='pendente' WHERE status='processando'", [])?;
    Ok(())
}

pub fn marcar_inicio(conn: &Connection, id: i64) -> Result<()> {
    conn.execute(
        "UPDATE ingestao SET status='processando', inicio=?2 WHERE id=?1",
        params![id, agora()],
    )?;
    Ok(())
}

/// Cancela uma ingestão que ainda não começou. Devolve a origem.
pub fn cancelar_pendente(conn: &Connection, id: i64) -> Result<Option<String>> {
    let origem: Option<String> = conn
        .query_row("SELECT origem FROM ingestao WHERE id=?1 AND status='pendente'", [id], |r| r.get(0))
        .optional()?;
    if origem.is_some() {
        conn.execute(
            "UPDATE ingestao SET status='cancelada', fim=?2, log='cancelada antes de começar' WHERE id=?1",
            params![id, agora()],
        )?;
    }
    Ok(origem)
}

pub fn status_ingestao(conn: &Connection, id: i64) -> Result<Option<String>> {
    Ok(conn.query_row("SELECT status FROM ingestao WHERE id=?1", [id], |r| r.get(0)).optional()?)
}

pub fn marcar_cancelada(conn: &Connection, id: i64, log: &str) -> Result<()> {
    conn.execute(
        "UPDATE ingestao SET status='cancelada', fim=?2, log=?3 WHERE id=?1",
        params![id, agora(), log],
    )?;
    Ok(())
}

pub fn marcar_fim(conn: &Connection, id: i64, ok: bool, relatorio: Option<&str>, log: &str) -> Result<()> {
    conn.execute(
        "UPDATE ingestao SET status=?2, fim=?3, relatorio=?4, log=?5 WHERE id=?1",
        params![id, if ok { "ok" } else { "erro" }, agora(), relatorio, log],
    )?;
    Ok(())
}

pub fn listar_ingestoes(conn: &Connection, limite: usize) -> Result<Vec<Ingestao>> {
    let mut st = conn.prepare(
        "SELECT id, origem, status, criado_em, inicio, fim, relatorio, log FROM ingestao ORDER BY id DESC LIMIT ?1",
    )?;
    let v = st
        .query_map([limite as i64], |r| {
            let rel: Option<String> = r.get(6)?;
            Ok(Ingestao {
                id: r.get(0)?,
                origem: r.get(1)?,
                status: r.get(2)?,
                criado_em: r.get(3)?,
                inicio: r.get(4)?,
                fim: r.get(5)?,
                relatorio: rel.and_then(|s| serde_json::from_str(&s).ok()),
                log: r.get(7)?,
            })
        })?
        .collect::<Result<_, _>>()?;
    Ok(v)
}

// ------------------------------------------------------------------ não encontrados

pub fn registrar_nao_encontrado(conn: &Connection, dados: &serde_json::Value) -> Result<()> {
    conn.execute(
        "INSERT INTO nao_encontrado(quando, dados) VALUES (?1, ?2)",
        params![agora(), dados.to_string()],
    )?;
    Ok(())
}

pub fn listar_nao_encontrados(conn: &Connection, limite: usize) -> Result<Vec<serde_json::Value>> {
    let mut st = conn.prepare("SELECT quando, dados FROM nao_encontrado ORDER BY id DESC LIMIT ?1")?;
    let v = st
        .query_map([limite as i64], |r| {
            let quando: String = r.get(0)?;
            let dados: String = r.get(1)?;
            Ok(serde_json::json!({
                "quando": quando,
                "dados": serde_json::from_str::<serde_json::Value>(&dados).unwrap_or_default(),
            }))
        })?
        .collect::<Result<_, _>>()?;
    Ok(v)
}
