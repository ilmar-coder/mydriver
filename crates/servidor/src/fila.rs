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
    let _ = db::marcar_inicio(conn, id);
    tracing::info!("ingestão #{id}: {origem}");
    let mut log = String::new();
    let caminho = PathBuf::from(origem);
    let opcoes = Opcoes { extrair: true, ingestao_id: Some(id) };
    let r = ingerir::ingerir(amb, conn, &caminho, &opcoes, &mut |l: &str| {
        tracing::debug!("#{id} {l}");
        if log.len() < LOG_MAX {
            log.push_str(l);
            log.push('\n');
        }
    });
    let na_entrada = caminho.starts_with(&amb.dirs.entrada);
    match r {
        Ok(rel) => {
            let json = serde_json::to_string(&rel).ok();
            let _ = db::marcar_fim(conn, id, true, json.as_deref(), &log);
            tracing::info!("ingestão #{id} ok: {} pacotes novos", rel.pacotes_novos);
            if na_entrada {
                if amb.cfg.apagar_original {
                    remover(&caminho);
                } else {
                    mover(&caminho, &amb.dirs.processados);
                }
            }
        }
        Err(e) => {
            log.push_str(&format!("ERRO: {e:#}\n"));
            let _ = db::marcar_fim(conn, id, false, None, &log);
            tracing::warn!("ingestão #{id} falhou: {e:#}");
            if na_entrada {
                mover(&caminho, &amb.dirs.falhas);
            }
        }
    }
}

fn remover(p: &Path) {
    let r = if p.is_dir() { std::fs::remove_dir_all(p) } else { std::fs::remove_file(p) };
    if let Err(e) = r {
        tracing::warn!("não apaguei {}: {e}", p.display());
    }
}

fn mover(p: &Path, pasta: &Path) {
    let nome = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "item".into());
    let destino = nome_livre(pasta, &nome);
    if let Err(e) = std::fs::rename(p, &destino) {
        tracing::warn!("não movi {} para {}: {e}", p.display(), destino.display());
    }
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
    loop {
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
