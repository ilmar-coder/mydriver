//! Trabalho em segundo plano: vigia a pasta `entrada/` e processa a fila
//! de ingestão, um envio por vez (o Raspberry roda outros projetos).

use crate::ingerir::{self, Opcoes};
use crate::{db, Ambiente};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

const LOG_MAX: usize = 256 * 1024;

pub fn iniciar(amb: Arc<Ambiente>) {
    let a = amb.clone();
    std::thread::Builder::new()
        .name("ingestao".into())
        .spawn(move || trabalhador(a))
        .expect("thread de ingestão");
    std::thread::Builder::new()
        .name("vigia-entrada".into())
        .spawn(move || vigia(amb))
        .expect("thread da entrada");
}

fn trabalhador(amb: Arc<Ambiente>) {
    let mut conn = match db::abrir(&amb.dirs.banco) {
        Ok(c) => c,
        Err(e) => {
            tracing::error!("fila: não abri o banco: {e:#}");
            return;
        }
    };
    if let Err(e) = db::reiniciar_interrompidas(&conn) {
        tracing::warn!("fila: {e:#}");
    }
    loop {
        match db::proxima_ingestao(&conn) {
            Ok(Some((id, origem))) => processar(&amb, &mut conn, id, &origem),
            Ok(None) => std::thread::sleep(Duration::from_secs(5)),
            Err(e) => {
                tracing::error!("fila: {e:#}");
                std::thread::sleep(Duration::from_secs(30));
            }
        }
    }
}

pub fn processar(amb: &Ambiente, conn: &mut rusqlite::Connection, id: i64, origem: &str) {
    crate::cancelar::limpar();
    let _ = db::marcar_inicio(conn, id);
    tracing::info!("ingestão #{id}: {origem}");
    let mut log = String::new();
    let caminho = PathBuf::from(origem);
    // Senha do envio primeiro, depois as que já abriram outros arquivos.
    let senha_envio = db::senha_da_ingestao(conn, id).ok().flatten();
    let mut senhas: Vec<String> = senha_envio.iter().cloned().collect();
    for s in db::senhas_conhecidas(conn).unwrap_or_default() {
        if !senhas.contains(&s) {
            senhas.push(s);
        }
    }
    let opcoes = Opcoes { extrair: true, ingestao_id: Some(id), senhas };
    let r = ingerir::ingerir(amb, conn, &caminho, &opcoes, &mut |l: &str| {
        tracing::debug!("#{id} {l}");
        if log.len() < LOG_MAX {
            log.push_str(l);
            log.push('\n');
        }
    });
    let na_entrada = caminho.starts_with(&amb.dirs.entrada);
    // Nenhum .inf de impressora em lugar nenhum: não apaga o original, que vai
    // para falhas/ (dá para mandar de novo quando o servidor souber abri-lo).
    let r = r.and_then(|rel| {
        if rel.infs_lidos == 0 && rel.pacotes_novos == 0 && rel.pacotes_duplicados == 0 {
            let motivo = if log.contains("protegido por senha") {
                "arquivo protegido por senha: clique em \"Tentar de novo\" e informe a senha"
            } else if rel.compactados_falhos > 0 {
                "nenhum driver encontrado: o instalador não pôde ser aberto (veja os avisos acima)"
            } else {
                "nenhum driver de impressora (.inf) encontrado"
            };
            anyhow::bail!("{motivo}; o arquivo original ficou guardado em falhas/")
        }
        Ok(rel)
    });
    // Todos os drivers recusados (faltam arquivos): falha, e o original não
    // serve para nada, então não vai para falhas/.
    let tudo_recusado = matches!(&r, Ok(rel) if rel.pacotes_recusados > 0 && rel.pacotes_novos == 0 && rel.pacotes_duplicados == 0);
    // A senha informada abriu o arquivo: fica guardada para os próximos.
    if let (Ok(rel), Some(s)) = (&r, &senha_envio) {
        if rel.compactados_abertos > 0 {
            let _ = db::guardar_senha(conn, s);
        }
    }
    match r {
        Ok(rel) if tudo_recusado && rel.compactados_falhos == 0 => {
            log.push_str(
                "Nenhum driver completo: faltam arquivos para instalar (.cab, .dll, .cat...). \
                 Envie o driver completo baixado do site do fabricante.\n",
            );
            let json = serde_json::to_string(&rel).ok();
            if na_entrada {
                remover(&caminho);
            }
            let _ = db::marcar_fim(conn, id, false, json.as_deref(), &log);
        }
        Ok(rel) if na_entrada && rel.compactados_falhos > 0 => {
            // Achou drivers, mas algum compactado lá dentro não abriu: guarda o
            // original em vez de apagar, para não perder o que não foi lido.
            log.push_str(&format!(
                "{} compactado(s) não abriram; o original ficou guardado em falhas/\n",
                rel.compactados_falhos
            ));
            let json = serde_json::to_string(&rel).ok();
            // Tira o arquivo da entrada antes de marcar o fim: senão o vigia
            // da pasta o vê ali sem ingestão aberta e põe na fila de novo.
            guardar_falha(conn, id, &caminho, &amb.dirs.falhas);
            let _ = db::marcar_fim(conn, id, true, json.as_deref(), &log);
        }
        Ok(rel) => {
            let json = serde_json::to_string(&rel).ok();
            if na_entrada {
                if amb.cfg.apagar_original {
                    remover(&caminho);
                } else {
                    mover(&caminho, &amb.dirs.processados);
                }
            }
            let _ = db::marcar_fim(conn, id, true, json.as_deref(), &log);
            tracing::info!("ingestão #{id} ok: {} pacotes novos", rel.pacotes_novos);
        }
        Err(_) if crate::cancelar::pedido() => {
            crate::cancelar::limpar();
            log.push_str("CANCELADO pelo usuário; o arquivo enviado foi apagado do servidor\n");
            if na_entrada {
                remover(&caminho);
            }
            let _ = db::marcar_cancelada(conn, id, &log);
            tracing::info!("ingestão #{id} cancelada");
        }
        Err(e) => {
            log.push_str(&format!("ERRO: {e:#}\n"));
            if na_entrada {
                guardar_falha(conn, id, &caminho, &amb.dirs.falhas);
            }
            let _ = db::marcar_fim(conn, id, false, None, &log);
            tracing::warn!("ingestão #{id} falhou: {e:#}");
        }
    }
}

pub fn remover(p: &Path) {
    let r = if p.is_dir() { std::fs::remove_dir_all(p) } else { std::fs::remove_file(p) };
    if let Err(e) = r {
        tracing::warn!("não apaguei {}: {e}", p.display());
    }
}

fn mover(p: &Path, pasta: &Path) -> Option<PathBuf> {
    let nome = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "item".into());
    let destino = nome_livre(pasta, &nome);
    match std::fs::rename(p, &destino) {
        Ok(()) => Some(destino),
        Err(e) => {
            tracing::warn!("não movi {} para {}: {e}", p.display(), destino.display());
            None
        }
    }
}

/// Move o original para falhas/ e anota onde ficou (para "Tentar de novo").
fn guardar_falha(conn: &rusqlite::Connection, id: i64, p: &Path, falhas: &Path) {
    let destino = mover(p, falhas);
    let _ = db::marcar_guardado(conn, id, destino.as_ref().map(|d| d.display().to_string()).as_deref());
}

/// `pasta/nome`, ou `pasta/nome-2`, `-3`... se já existir.
pub fn nome_livre(pasta: &Path, nome: &str) -> PathBuf {
    let mut destino = pasta.join(nome);
    let mut n = 2;
    while destino.exists() {
        destino = pasta.join(format!("{nome}-{n}"));
        n += 1;
    }
    destino
}

/// Tamanho total e modificação mais recente (inclui arquivos ocultos, que
/// são os temporários de cópias em andamento).
fn retrato(p: &Path) -> (u64, SystemTime) {
    let mut total = 0;
    let mut recente = SystemTime::UNIX_EPOCH;
    for e in walkdir::WalkDir::new(p).follow_links(false).into_iter().flatten() {
        if let Ok(m) = e.metadata() {
            if m.is_file() {
                total += m.len();
            }
            if let Ok(t) = m.modified() {
                recente = recente.max(t);
            }
        }
    }
    (total, recente)
}

/// Envios pelo painel que ficaram pela metade (navegador fechado, queda de
/// rede): `entrada/.lote-*` parados há mais de `idade`. Só mexe em `.lote-*`;
/// cópias manuais como `.Acervo` nunca são apagadas.
pub fn limpar_lotes_abandonados(entrada: &Path, idade: Duration) -> usize {
    let mut n = 0;
    for e in std::fs::read_dir(entrada).into_iter().flatten().flatten() {
        if !e.file_name().to_string_lossy().starts_with(".lote-") {
            continue;
        }
        let p = e.path();
        let parado = SystemTime::now().duration_since(retrato(&p).1).unwrap_or_default();
        if parado >= idade && std::fs::remove_dir_all(&p).is_ok() {
            tracing::info!("entrada: envio abandonado removido ({})", p.display());
            n += 1;
        }
    }
    n
}

pub const LOTE_ABANDONADO: Duration = Duration::from_secs(24 * 3600);

/// Um item da entrada só entra na fila depois de ficar parado (sem crescer)
/// por um tempo, para não pegar cópia pela metade.
fn vigia(amb: Arc<Ambiente>) {
    let conn = match db::abrir(&amb.dirs.banco) {
        Ok(c) => c,
        Err(e) => {
            tracing::error!("vigia: não abri o banco: {e:#}");
            return;
        }
    };
    let mut vistos: HashMap<PathBuf, ((u64, SystemTime), Instant)> = HashMap::new();
    // o que já foi enfileirado, para não repetir se não puder ser movido
    let mut enfileirados: std::collections::HashSet<(PathBuf, (u64, SystemTime))> = Default::default();
    let mut ultima_limpeza: Option<Instant> = None;
    loop {
        if ultima_limpeza.map_or(true, |t| t.elapsed() >= Duration::from_secs(3600)) {
            limpar_lotes_abandonados(&amb.dirs.entrada, LOTE_ABANDONADO);
            ultima_limpeza = Some(Instant::now());
        }
        if let Ok(rd) = std::fs::read_dir(&amb.dirs.entrada) {
            let mut presentes = Vec::new();
            for e in rd.flatten() {
                let nome = e.file_name().to_string_lossy().to_string();
                if nome.starts_with('.') {
                    continue; // envio em andamento (.lote-*), ou oculto
                }
                let p = e.path();
                presentes.push(p.clone());
                let r = retrato(&p);
                let parado_ha = SystemTime::now().duration_since(r.1).unwrap_or_default();
                match vistos.get(&p) {
                    Some((ant, desde)) if *ant == r => {
                        if desde.elapsed() >= Duration::from_secs(20) && parado_ha >= Duration::from_secs(30) {
                            let origem = p.display().to_string();
                            if !enfileirados.contains(&(p.clone(), r)) && !db::ja_na_fila(&conn, &origem).unwrap_or(true) {
                                enfileirados.insert((p.clone(), r));
                                match db::enfileirar(&conn, &origem) {
                                    Ok(id) => tracing::info!("entrada: {nome} na fila (#{id})"),
                                    Err(e) => tracing::warn!("entrada: {e:#}"),
                                }
                            }
                        }
                    }
                    _ => {
                        vistos.insert(p, (r, Instant::now()));
                    }
                }
            }
            vistos.retain(|p, _| presentes.contains(p));
            enfileirados.retain(|(p, _)| presentes.contains(p));
        }
        std::thread::sleep(Duration::from_secs(10));
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn apaga_so_lotes_parados() {
        let d = tempfile::tempdir().unwrap();
        for n in [".lote-velho", ".Acervo", "Drivers"] {
            std::fs::create_dir_all(d.path().join(n)).unwrap();
            std::fs::write(d.path().join(n).join("a.bin"), b"x").unwrap();
        }
        // idade zero: tudo está "parado"; só o .lote-* pode sair
        assert_eq!(limpar_lotes_abandonados(d.path(), Duration::ZERO), 1);
        assert!(!d.path().join(".lote-velho").exists());
        assert!(d.path().join(".Acervo").exists() && d.path().join("Drivers").exists());
        // recente: fica
        std::fs::create_dir_all(d.path().join(".lote-novo")).unwrap();
        assert_eq!(limpar_lotes_abandonados(d.path(), LOTE_ABANDONADO), 0);
    }
}
