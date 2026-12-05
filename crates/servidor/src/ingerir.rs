//! Ingestão: recebe uma pasta ou arquivo, abre tudo que for compactado,
//! acha os drivers (`.inf` de impressora/scanner), separa só os arquivos que
//! cada driver usa, guarda sem duplicar (por SHA-256) e cataloga no banco.
//!
//! O resto (manuais, utilitários, instaladores, imagens) é descartado:
//! nada além dos arquivos referenciados pelo INF entra na biblioteca.

use crate::extrair::{self, tamanho_pasta};
use crate::inf::{decodificar, Inf, InfoDriver};
use crate::{catalogo, db, Ambiente};
use anyhow::{bail, Context, Result};
use mydriver_comum::{
    chave_hwid, eh_universal, id_pacote, nome_compacto, normalizar_fabricante, sem_crc, Arch, ArquivoPacote,
    Assinatura,
};
use rusqlite::{params, Connection};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

#[derive(Debug, Clone)]
pub struct Opcoes {
    /// Abrir `.zip`/`.exe`/`.rar`... encontrados.
    pub extrair: bool,
    pub ingestao_id: Option<i64>,
    /// Senhas para compactados protegidos.
    pub senhas: Vec<String>,
}

impl Default for Opcoes {
    fn default() -> Self {
        Opcoes { extrair: true, ingestao_id: None, senhas: vec![] }
    }
}

#[derive(Debug, Default, Clone, Serialize)]
pub struct Relatorio {
    pub pacotes_novos: u64,
    pub pacotes_duplicados: u64,
    pub modelos_novos: u64,
    pub infs_lidos: u64,
    pub infs_ignorados: u64,
    pub arquivos_novos: u64,
    pub bytes_novos: u64,
    pub bytes_entrada: u64,
    pub compactados_abertos: u64,
    pub compactados_falhos: u64,
    pub pacotes_incompletos: u64,
    /// Drivers recusados: faltam arquivos para instalar em qualquer arquitetura.
    #[serde(default)]
    pub pacotes_recusados: u64,
    pub erros: Vec<String>,
}

const MAX_ERROS: usize = 200;

impl Relatorio {
    fn erro(&mut self, log: &mut dyn FnMut(&str), msg: String) {
        log(&format!("aviso: {msg}"));
        if self.erros.len() < MAX_ERROS {
            self.erros.push(msg);
        }
    }
}

struct Raiz {
    dir: PathBuf,
    profundidade: u32,
    /// Raiz temporária (criada pela extração), apagada depois de lida.
    temporaria: bool,
    /// Como mostrar no relatório: "pasta/arquivo.zip>interno.exe".
    rotulo: String,
}

pub fn ingerir(
    amb: &Ambiente,
    conn: &mut Connection,
    origem: &Path,
    opcoes: &Opcoes,
    log: &mut dyn FnMut(&str),
) -> Result<Relatorio> {
    if !origem.exists() {
        bail!("{} não existe", origem.display());
    }
    let carimbo = chrono::Local::now().format("%Y%m%d-%H%M%S%3f");
    let trabalho = amb.dirs.trabalho.join(format!("ing-{carimbo}-{}", std::process::id()));
    std::fs::create_dir_all(&trabalho)?;
    let r = ingerir_em(amb, conn, origem, opcoes, &trabalho, log);
    let _ = std::fs::remove_dir_all(&trabalho);
    r
}

fn ingerir_em(
    amb: &Ambiente,
    conn: &mut Connection,
    origem: &Path,
    opcoes: &Opcoes,
    trabalho: &Path,
    log: &mut dyn FnMut(&str),
) -> Result<Relatorio> {
    let mut rel = Relatorio::default();
    let ferramentas = extrair::Ferramentas { senhas: opcoes.senhas.clone(), ..amb.ferramentas.clone() };
    let limite_total = amb.cfg.limite_extracao_gb.saturating_mul(1_000_000_000);
    let mut extraido_total = 0u64;
    let mut contador = 0u64;
    let nome_origem = origem.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();

    let mut raizes: Vec<Raiz> = Vec::new();
    if origem.is_file() {
        rel.bytes_entrada = origem.metadata().map(|m| m.len()).unwrap_or(0);
        if origem.extension().is_some_and(|e| e.eq_ignore_ascii_case("inf")) {
            raizes.push(Raiz {
                dir: origem.parent().unwrap_or(Path::new(".")).to_path_buf(),
                profundidade: 0,
                temporaria: false,
                rotulo: nome_origem.clone(),
            });
        } else {
            let destino = trabalho.join("x0");
            let n = extrair::extrair(&ferramentas, origem, &destino, limite_total)
                .with_context(|| format!("não consegui abrir {}", origem.display()))?;
            extraido_total += n;
            rel.compactados_abertos += 1;
            raizes.push(Raiz { dir: destino, profundidade: 1, temporaria: true, rotulo: nome_origem.clone() });
        }
    } else {
        rel.bytes_entrada = tamanho_pasta(origem);
        raizes.push(Raiz { dir: origem.to_path_buf(), profundidade: 0, temporaria: false, rotulo: nome_origem });
    }

    let mut i = 0;
    while i < raizes.len() {
        if crate::cancelar::pedido() {
            bail!("{}", crate::cancelar::MENSAGEM);
        }
        let (dir, prof, temporaria, rotulo) = {
            let r = &raizes[i];
            (r.dir.clone(), r.profundidade, r.temporaria, r.rotulo.clone())
        };
        i += 1;
        log(&format!("lendo {rotulo}"));

        let mut infs_por_pasta: BTreeMap<PathBuf, Vec<PathBuf>> = BTreeMap::new();
        let mut compactados: Vec<PathBuf> = Vec::new();
        for e in WalkDir::new(&dir).follow_links(false) {
            let e = match e {
                Ok(e) => e,
                Err(err) => {
                    rel.erro(log, format!("{rotulo}: {err}"));
                    continue;
                }
            };
            if !e.file_type().is_file() {
                continue;
            }
            let p = e.path();
            let ext = p.extension().and_then(|x| x.to_str()).unwrap_or("").to_ascii_lowercase();
            if ext == "inf" {
                if let Some(pai) = p.parent() {
                    infs_por_pasta.entry(pai.to_path_buf()).or_default().push(p.to_path_buf());
                }
            } else if opcoes.extrair && prof < amb.cfg.profundidade_maxima && extrair::identificar(p).is_some() {
                compactados.push(p.to_path_buf());
            }
        }

        for (pasta, infs) in &infs_por_pasta {
            if let Err(e) = processar_pasta(amb, conn, pasta, infs, &rotulo, opcoes, &mut rel, log) {
                rel.erro(log, format!("{}: {e:#}", pasta.display()));
            }
        }

        for arq in compactados {
            if crate::cancelar::pedido() {
                bail!("{}", crate::cancelar::MENSAGEM);
            }
            if extraido_total >= limite_total {
                rel.erro(log, "limite de extração atingido; o resto não foi aberto".into());
                break;
            }
            contador += 1;
            let destino = trabalho.join(format!("x{contador}"));
            let nome = arq.strip_prefix(&dir).unwrap_or(&arq).display().to_string();
            match extrair::extrair(&ferramentas, &arq, &destino, limite_total - extraido_total) {
                Ok(n) => {
                    extraido_total += n;
                    rel.compactados_abertos += 1;
                    raizes.push(Raiz {
                        dir: destino,
                        profundidade: prof + 1,
                        temporaria: true,
                        rotulo: format!("{rotulo}>{nome}"),
                    });
                }
                Err(e) => {
                    let _ = std::fs::remove_dir_all(&destino);
                    // exe comum (utilitário, desinstalador...) não é erro, só não é instalador
                    if e.to_string().contains("executável comum") {
                        log(&format!("{rotulo}>{nome}: programa comum, sem driver dentro (ignorado)"));
                    } else {
                        rel.compactados_falhos += 1;
                        rel.erro(log, format!("{rotulo}>{nome}: {e:#}"));
                    }
                }
            }
        }

        if temporaria {
            extraido_total = extraido_total.saturating_sub(tamanho_pasta(&dir));
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    log(&format!(
        "fim: {} pacotes novos, {} repetidos, {} modelos, {} MB guardados",
        rel.pacotes_novos,
        rel.pacotes_duplicados,
        rel.modelos_novos,
        rel.bytes_novos / 1_000_000
    ));
    Ok(rel)
}

/// `pasta/arq.dll` -> `pasta/arq.dl_`; `arq.e` -> `arq.e_`; `arq` -> `arq._`.
fn nome_compactado(rel: &str) -> String {
    let (dir, nome) = rel.rsplit_once('/').map(|(d, n)| (format!("{d}/"), n)).unwrap_or((String::new(), rel));
    let novo = match nome.rsplit_once('.') {
        Some((base, ext)) if ext.len() >= 3 => format!("{base}.{}_", &ext[..ext.len() - 1]),
        Some((base, ext)) => format!("{base}.{ext}_"),
        None => format!("{nome}._"),
    };
    format!("{dir}{novo}")
}

#[cfg(test)]
#[test]
fn nomes_compactados() {
    assert_eq!(nome_compactado("epset64.dll"), "epset64.dl_");
    assert_eq!(nome_compactado("arm64/e_jc1yoe.dcx"), "arm64/e_jc1yoe.dc_");
    assert_eq!(nome_compactado("a.e"), "a.e_");
    assert_eq!(nome_compactado("leiame"), "leiame._");
}

/// Lista recursiva dos arquivos da pasta: caminho relativo em minúsculas ->
/// (caminho relativo real, caminho absoluto). O INF não diferencia
/// maiúsculas, o Linux sim.
fn mapa_arquivos(pasta: &Path) -> HashMap<String, (String, PathBuf)> {
    let mut m = HashMap::new();
    for e in WalkDir::new(pasta).follow_links(false).into_iter().flatten() {
        if !e.file_type().is_file() {
            continue;
        }
        if let Ok(rel) = e.path().strip_prefix(pasta) {
            let rel = rel.to_string_lossy().replace('\\', "/");
            m.insert(rel.to_lowercase(), (rel, e.path().to_path_buf()));
        }
    }
    m
}

fn sha256_arquivo(p: &Path) -> Result<(String, u64)> {
    let mut f = BufReader::with_capacity(1 << 20, File::open(p)?);
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut total = 0u64;
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
        total += n as u64;
    }
    Ok((hex::encode(h.finalize()), total))
}

#[allow(clippy::too_many_arguments)]
fn processar_pasta(
    amb: &Ambiente,
    conn: &mut Connection,
    pasta: &Path,
    infs: &[PathBuf],
    rotulo: &str,
    opcoes: &Opcoes,
    rel: &mut Relatorio,
    log: &mut dyn FnMut(&str),
) -> Result<()> {
    // 1. ler os INFs e ficar só com os de impressora/scanner
    let mut aceitos: Vec<(String, InfoDriver)> = Vec::new();
    for inf_path in infs {
        rel.infs_lidos += 1;
        let bytes = std::fs::read(inf_path)?;
        let info = Inf::parse(&decodificar(&bytes)).info_driver();
        if !info.classe_aceita(&amb.cfg.classes) || info.modelos.is_empty() {
            rel.infs_ignorados += 1;
            continue;
        }
        let nome = inf_path.file_name().unwrap().to_string_lossy().to_string();
        aceitos.push((nome, info));
    }
    if aceitos.is_empty() {
        return Ok(());
    }

    // 2. separar só os arquivos que os drivers usam
    let mapa = mapa_arquivos(pasta);
    let mut escolhidos: BTreeMap<String, (String, PathBuf)> = BTreeMap::new();
    let mut faltando: Vec<String> = Vec::new();
    let mut modo = "referencias";
    let adicionar = |rel_lower: &str, escolhidos: &mut BTreeMap<String, (String, PathBuf)>| -> bool {
        match mapa.get(rel_lower) {
            Some(v) => {
                escolhidos.insert(rel_lower.to_string(), v.clone());
                true
            }
            None => false,
        }
    };
    for (nome, info) in &aceitos {
        adicionar(&nome.to_lowercase(), &mut escolhidos);
        for c in &info.catalogos {
            if !adicionar(&c.to_lowercase(), &mut escolhidos) {
                faltando.push(c.clone());
            }
        }
        if info.arquivos.is_empty() {
            // INF sem [SourceDisksFiles]: guarda a pasta (sem subpastas)
            modo = "pasta";
            for (k, (r, _)) in mapa.iter() {
                if !r.contains('/') {
                    let k = k.clone();
                    adicionar(&k, &mut escolhidos);
                }
            }
        } else {
            for a in &info.arquivos {
                let a_min = a.to_lowercase();
                // O Windows também aceita a versão compactada do arquivo, com
                // `_` no fim da extensão (EPSET64.DLL -> EPSET64.DL_).
                if !adicionar(&a_min, &mut escolhidos) && !adicionar(&nome_compactado(&a_min), &mut escolhidos) {
                    faltando.push(a.clone());
                }
            }
        }
    }

    // Sem tudo que o Windows precisa em nenhuma arquitetura, o driver não
    // instala: não entra no catálogo.
    let archs_ok = archs_completas(aceitos.iter().map(|(_, i)| ("", i)), |f| {
        let f = f.to_lowercase();
        mapa.contains_key(&f) || mapa.contains_key(&nome_compactado(&f))
    });
    if archs_ok.is_empty() {
        rel.pacotes_recusados += 1;
        let mut exemplos: Vec<&str> = faltando.iter().map(String::as_str).take(4).collect();
        if faltando.len() > 4 {
            exemplos.push("...");
        }
        rel.erro(
            log,
            format!(
                "recusado {}: faltam {} arquivo(s) para instalar ({}) — envie o driver completo do fabricante",
                aceitos.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>().join(", "),
                faltando.len(),
                exemplos.join(", ")
            ),
        );
        return Ok(());
    }

    // 3. calcular os hashes e o ID do pacote
    let mut arquivos: Vec<ArquivoPacote> = Vec::with_capacity(escolhidos.len());
    let mut caminhos: Vec<PathBuf> = Vec::with_capacity(escolhidos.len());
    for (_, (r, abs)) in escolhidos {
        let (sha, tam) = sha256_arquivo(&abs).with_context(|| format!("lendo {}", abs.display()))?;
        arquivos.push(ArquivoPacote { caminho: r, sha256: sha, tamanho: tam });
        caminhos.push(abs);
    }
    let id = id_pacote(&arquivos);
    let pasta_rel = pasta.display().to_string();
    if db::pacote_existe(conn, &id)? {
        rel.pacotes_duplicados += 1;
        return Ok(());
    }

    // 4. assinatura: a melhor entre os catálogos do pacote (WHQL > fabricante),
    // para o resultado não depender da ordem em que os .inf foram lidos.
    let mut assinatura = Assinatura::Ausente;
    let mut assinante = None;
    let rank = |a: Assinatura| match a {
        Assinatura::Whql => 3,
        Assinatura::Fabricante => 2,
        Assinatura::Ilegivel => 1,
        Assinatura::Ausente => 0,
    };
    let mut lidos = std::collections::HashSet::new();
    for (_, info) in &aceitos {
        for c in &info.catalogos {
            let c = c.to_lowercase();
            if !lidos.insert(c.clone()) {
                continue;
            }
            if let Some((_, abs)) = mapa.get(&c) {
                if abs.metadata().map(|m| m.len()).unwrap_or(0) < 64_000_000 {
                    let (a, quem) = catalogo::analisar(&std::fs::read(abs)?);
                    if rank(a) > rank(assinatura) {
                        assinatura = a;
                        assinante = quem;
                    }
                }
            }
        }
    }

    // 5. guardar os arquivos (sem duplicar) e só então gravar no banco
    let mut novos_blobs: Vec<(String, u64)> = Vec::new();
    for (a, abs) in arquivos.iter().zip(&caminhos) {
        let destino = amb.dirs.blob(&a.sha256);
        if destino.exists() {
            continue;
        }
        std::fs::create_dir_all(destino.parent().unwrap())?;
        let tmp = destino.with_extension("tmp");
        std::fs::copy(abs, &tmp)?;
        std::fs::rename(&tmp, &destino)?;
        novos_blobs.push((a.sha256.clone(), a.tamanho));
    }

    let primeiro = &aceitos[0].1;
    let fabricante = primeiro
        .modelos
        .first()
        .map(|m| m.fabricante.clone())
        .or_else(|| primeiro.provedor.clone())
        .unwrap_or_else(|| "Desconhecido".into());
    let tamanho: u64 = arquivos.iter().map(|a| a.tamanho).sum();
    let completo = faltando.is_empty();

    let tx = conn.transaction()?;
    tx.execute(
        "INSERT INTO pacote(id, fabricante, fabricante_canon, provedor, classe, versao, data, assinatura,
                            assinante, completo, faltando, modo, tamanho, n_arquivos, origem, ingestao_id, criado_em, archs_ok)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18)",
        params![
            id,
            fabricante,
            normalizar_fabricante(&fabricante),
            primeiro.provedor,
            primeiro.classe,
            primeiro.versao,
            primeiro.data,
            assinatura.como_str(),
            assinante,
            completo,
            faltando.len() as i64,
            modo,
            tamanho as i64,
            arquivos.len() as i64,
            format!("{rotulo} :: {pasta_rel}"),
            opcoes.ingestao_id,
            db::agora(),
            archs_ok,
        ],
    )?;
    for a in &arquivos {
        tx.execute(
            "INSERT INTO arquivo(pacote_id, caminho, sha256, tamanho) VALUES (?1,?2,?3,?4)",
            params![id, a.caminho, a.sha256, a.tamanho as i64],
        )?;
    }
    for a in &arquivos {
        tx.execute(
            "INSERT OR IGNORE INTO blob(sha256, tamanho) VALUES (?1,?2)",
            params![a.sha256, a.tamanho as i64],
        )?;
    }
    let mut nomes = std::collections::HashSet::new();
    for (nome_inf, info) in &aceitos {
        tx.execute(
            "INSERT INTO inf(pacote_id, caminho, classe, provedor, versao, data) VALUES (?1,?2,?3,?4,?5,?6)",
            params![id, nome_inf, info.classe, info.provedor, info.versao, info.data],
        )?;
        let inf_id = tx.last_insert_rowid();
        for m in &info.modelos {
            tx.execute(
                "INSERT INTO modelo(pacote_id, inf_id, fabricante, fabricante_canon, nome, nome_norm, arch, secao, universal)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
                params![
                    id,
                    inf_id,
                    m.fabricante,
                    normalizar_fabricante(&m.fabricante),
                    m.nome,
                    nome_compacto(&m.nome),
                    m.arch.como_str(),
                    m.secao_instalacao,
                    eh_universal(&m.nome),
                ],
            )?;
            let mid = tx.last_insert_rowid();
            // o mesmo modelo aparece por arquitetura/versão do Windows e em
            // vários .inf do pacote: conta uma vez só
            nomes.insert(nome_compacto(&m.nome));
            let ids = m.hardware_ids.iter().map(|v| (v, 0)).chain(m.compatible_ids.iter().map(|v| (v, 1)));
            for (v, tipo) in ids {
                let chave = chave_hwid(v);
                let prefixo: String = chave.chars().take(6).collect();
                tx.execute(
                    "INSERT INTO hwid(modelo_id, valor, chave, sem_crc, prefixo, tipo) VALUES (?1,?2,?3,?4,?5,?6)",
                    params![mid, v, chave, sem_crc(&chave), prefixo, tipo],
                )?;
            }
        }
    }
    tx.commit()?;

    rel.pacotes_novos += 1;
    let modelos = nomes.len() as u64;
    rel.modelos_novos += modelos;
    rel.arquivos_novos += novos_blobs.len() as u64;
    rel.bytes_novos += novos_blobs.iter().map(|(_, t)| t).sum::<u64>();
    if !completo {
        rel.pacotes_incompletos += 1;
    }
    log(&format!(
        "+ {fabricante}: {} ({} modelos, {} arquivos{})",
        aceitos.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>().join(", "),
        modelos,
        arquivos.len(),
        if completo { String::new() } else { format!(", faltam {}", faltando.len()) }
    ));
    Ok(())
}

/// Arquiteturas (`"amd64,x86"`) em que todos os INFs do pacote têm o que
/// precisam. `infos`: (pasta do INF dentro do pacote, com `/` no fim, e o INF).
fn archs_completas<'a>(infos: impl Iterator<Item = (&'a str, &'a InfoDriver)> + Clone, tem: impl Fn(&str) -> bool) -> String {
    let mut ok = Vec::new();
    for a in [Arch::Amd64, Arch::X86, Arch::Arm64, Arch::Ia64] {
        let mut usado = false;
        let mut completo = true;
        for (pasta, info) in infos.clone() {
            for (_, v) in info.necessarios.iter().filter(|(x, _)| *x == a) {
                usado = true;
                completo &= v.iter().all(|f| tem(&format!("{pasta}{f}")));
            }
        }
        if usado && completo {
            ok.push(a.como_str());
        }
    }
    ok.join(",")
}

/// Recalcula em quais arquiteturas cada pacote instala, relendo os INFs
/// guardados. Devolve (pacotes conferidos, completos em alguma arquitetura,
/// sem nenhuma arquitetura completa).
pub fn reavaliar_completude(amb: &Ambiente, conn: &Connection) -> Result<(usize, usize, usize)> {
    let ids: Vec<String> =
        conn.prepare("SELECT id FROM pacote")?.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
    let (mut com, mut sem) = (0, 0);
    for id in &ids {
        let arquivos: HashMap<String, String> = conn
            .prepare("SELECT lower(caminho), sha256 FROM arquivo WHERE pacote_id=?1")?
            .query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        let mut infos: Vec<(String, InfoDriver)> = Vec::new();
        for (caminho, sha) in arquivos.iter().filter(|(c, _)| c.ends_with(".inf")) {
            let Ok(bytes) = std::fs::read(amb.dirs.blob(sha)) else { continue };
            let pasta = caminho.rsplit_once('/').map(|(d, _)| format!("{d}/")).unwrap_or_default();
            infos.push((pasta, Inf::parse(&decodificar(&bytes)).info_driver()));
        }
        if infos.is_empty() {
            continue;
        }
        let ok = archs_completas(infos.iter().map(|(p, i)| (p.as_str(), i)), |f| {
            let f = f.to_lowercase();
            arquivos.contains_key(&f) || arquivos.contains_key(&nome_compactado(&f))
        });
        if ok.is_empty() {
            sem += 1;
        } else {
            com += 1;
        }
        conn.execute("UPDATE pacote SET archs_ok=?1 WHERE id=?2", params![ok, id])?;
    }
    Ok((com + sem, com, sem))
}

/// Recalcula a assinatura de cada pacote com os `.cat` já guardados (a melhor
/// entre eles). Para pacotes indexados antes de uma correção no leitor.
pub fn reavaliar_assinaturas(amb: &Ambiente, conn: &Connection) -> Result<(usize, usize)> {
    let mut st = conn.prepare(
        "SELECT p.id, p.assinatura, a.sha256 FROM pacote p JOIN arquivo a ON a.pacote_id=p.id
         WHERE lower(a.caminho) LIKE '%.cat' ORDER BY p.id",
    )?;
    let linhas: Vec<(String, String, String)> =
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<Result<_, _>>()?;
    let rank = |a: Assinatura| match a {
        Assinatura::Whql => 3,
        Assinatura::Fabricante => 2,
        Assinatura::Ilegivel => 1,
        Assinatura::Ausente => 0,
    };
    let mut melhor: BTreeMap<String, (String, Assinatura, Option<String>)> = BTreeMap::new();
    for (id, atual, sha) in linhas {
        let Ok(bytes) = std::fs::read(amb.dirs.blob(&sha)) else { continue };
        let (a, quem) = catalogo::analisar(&bytes);
        let e = melhor.entry(id).or_insert((atual, Assinatura::Ausente, None));
        if rank(a) > rank(e.1) {
            e.1 = a;
            e.2 = quem;
        }
    }
    let mut mudaram = 0;
    for (id, (atual, a, quem)) in &melhor {
        if a.como_str() != atual {
            conn.execute(
                "UPDATE pacote SET assinatura=?1, assinante=?2 WHERE id=?3",
                params![a.como_str(), quem, id],
            )?;
            mudaram += 1;
        }
    }
    Ok((melhor.len(), mudaram))
}
