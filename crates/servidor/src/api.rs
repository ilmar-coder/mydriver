//! API HTTP (axum) e painel web.
//!
//! Leitura (busca, manifesto, download) exige token de técnico ou admin.
//! Envio, fila e remoção exigem o token de admin.
//! O token vai em `Authorization: Bearer <token>` ou `?token=` (links do navegador).

use crate::{aplicativos, busca, db, fila, Ambiente};
use axum::{
    body::Body,
    extract::{DefaultBodyLimit, Path as CaminhoUrl, Query, Request, State},
    http::{header, HeaderMap, StatusCode},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{delete, get, post},
    Json, Router,
};
use mydriver_comum::{PedidoBusca, RespostaBusca};
use futures_util::StreamExt;
use rusqlite::{Connection, OptionalExtension};
use serde::Deserialize;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncSeekExt, AsyncWriteExt};
use tower::ServiceExt;

pub struct Estado {
    pub amb: Arc<Ambiente>,
    pub conn: Mutex<Connection>,
}

pub struct ErroApi(StatusCode, String);

impl IntoResponse for ErroApi {
    fn into_response(self) -> Response {
        (self.0, Json(serde_json::json!({ "erro": self.1 }))).into_response()
    }
}

impl From<anyhow::Error> for ErroApi {
    fn from(e: anyhow::Error) -> Self {
        tracing::warn!("api: {e:#}");
        ErroApi(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}"))
    }
}

impl From<rusqlite::Error> for ErroApi {
    fn from(e: rusqlite::Error) -> Self {
        anyhow::Error::from(e).into()
    }
}

fn nao_achado(msg: &str) -> ErroApi {
    ErroApi(StatusCode::NOT_FOUND, msg.into())
}
fn invalido(msg: &str) -> ErroApi {
    ErroApi(StatusCode::BAD_REQUEST, msg.into())
}

/// Pedaço fora de ordem: o servidor só tem `tem` bytes desse arquivo.
fn conflito(tem: u64) -> ErroApi {
    ErroApi(StatusCode::CONFLICT, format!("pedaço fora de ordem: o servidor tem {tem} bytes deste arquivo"))
}

type R<T> = Result<T, ErroApi>;

// ------------------------------------------------------------------ autenticação

#[derive(PartialEq, PartialOrd)]
enum Nivel {
    Nenhum,
    Tecnico,
    Admin,
}

fn iguais(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn token_do_pedido(req: &Request) -> Option<String> {
    if let Some(v) = req.headers().get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()) {
        if let Some(t) = v.strip_prefix("Bearer ") {
            return Some(t.trim().to_string());
        }
    }
    req.uri().query().and_then(|q| {
        q.split('&').find_map(|p| p.strip_prefix("token=").map(|t| t.to_string()))
    })
}

fn nivel(e: &Estado, req: &Request) -> Nivel {
    let Some(t) = token_do_pedido(req) else { return Nivel::Nenhum };
    let tokens = &e.amb.cfg.tokens;
    if !tokens.admin.is_empty() && iguais(&t, &tokens.admin) {
        return Nivel::Admin;
    }
    if tokens.tecnicos.iter().any(|x| !x.is_empty() && iguais(&t, x)) {
        return Nivel::Tecnico;
    }
    Nivel::Nenhum
}

async fn exigir_tecnico(State(e): State<Arc<Estado>>, req: Request, next: Next) -> Response {
    if nivel(&e, &req) >= Nivel::Tecnico {
        next.run(req).await
    } else {
        ErroApi(StatusCode::UNAUTHORIZED, "token inválido".into()).into_response()
    }
}

async fn exigir_admin(State(e): State<Arc<Estado>>, req: Request, next: Next) -> Response {
    if nivel(&e, &req) >= Nivel::Admin {
        next.run(req).await
    } else {
        ErroApi(StatusCode::UNAUTHORIZED, "precisa do token de admin".into()).into_response()
    }
}

// ------------------------------------------------------------------ rotas

pub fn rotas(estado: Arc<Estado>) -> Router {
    let leitura = Router::new()
        .route("/api/v1/estatisticas", get(estatisticas))
        .route("/api/v1/buscar", post(buscar))
        .route("/api/v1/modelos", get(modelos))
        .route("/api/v1/catalogo", get(catalogo))
        .route("/api/v1/pacotes/{id}", get(pacote))
        .route("/api/v1/pacotes/{id}/zip", get(pacote_zip))
        .route("/api/v1/arquivos/{sha}", get(arquivo))
        .route("/api/v1/nao-encontrado", post(registrar_nao_encontrado))
        .route("/api/v1/aplicativos", get(listar_aplicativos))
        .route("/api/v1/aplicativos/{sha}/baixar", get(baixar_aplicativo))
        .route_layer(middleware::from_fn_with_state(estado.clone(), exigir_tecnico));

    let admin = Router::new()
        .route("/api/v1/ingestoes", get(ingestoes))
        .route("/api/v1/nao-encontrados", get(nao_encontrados))
        .route("/api/v1/pacotes/{id}", delete(remover_pacote))
        .route("/api/v1/envio/{lote}", post(envio_arquivo))
        .route("/api/v1/envio/{lote}/concluir", post(envio_concluir))
        .route("/api/v1/envio/{lote}/aplicativo", post(envio_aplicativo))
        .route("/api/v1/ingestoes/{id}/repetir", post(repetir_ingestao))
        .route("/api/v1/ingestoes/{id}/cancelar", post(cancelar_ingestao))
        .route("/api/v1/envio/{lote}", delete(cancelar_envio))
        .route("/api/v1/aplicativos/{sha}", delete(remover_aplicativo))
        .layer(DefaultBodyLimit::disable())
        .route_layer(middleware::from_fn_with_state(estado.clone(), exigir_admin));

    Router::new()
        .route("/", get(painel))
        .route("/api/v1/versao", get(versao))
        .merge(leitura)
        .merge(admin)
        .layer(tower_http::trace::TraceLayer::new_for_http())
        .with_state(estado)
}

async fn painel() -> Html<&'static str> {
    Html(include_str!("painel.html"))
}

async fn versao() -> Json<serde_json::Value> {
    Json(serde_json::json!({ "servidor": crate::VERSAO, "api": 1 }))
}

async fn estatisticas(State(e): State<Arc<Estado>>) -> R<Json<db::Estatisticas>> {
    let conn = e.conn.lock().unwrap();
    Ok(Json(db::estatisticas(&conn)?))
}

async fn buscar(State(e): State<Arc<Estado>>, Json(p): Json<PedidoBusca>) -> R<Json<RespostaBusca>> {
    let conn = e.conn.lock().unwrap();
    Ok(Json(busca::buscar(&conn, &p)?))
}

#[derive(Deserialize)]
struct ConsultaTexto {
    q: String,
    limite: Option<usize>,
}

async fn modelos(State(e): State<Arc<Estado>>, Query(c): Query<ConsultaTexto>) -> R<Json<Vec<db::ResultadoTexto>>> {
    let conn = e.conn.lock().unwrap();
    Ok(Json(db::buscar_texto(&conn, &c.q, c.limite.unwrap_or(100))?))
}

#[derive(Deserialize)]
struct ConsultaCatalogo {
    fabricante: Option<String>,
}

/// Sem `fabricante`: a lista de fabricantes. Com: os modelos daquele fabricante.
async fn catalogo(State(e): State<Arc<Estado>>, Query(c): Query<ConsultaCatalogo>) -> R<Response> {
    let conn = e.conn.lock().unwrap();
    Ok(match c.fabricante.as_deref().map(str::trim).filter(|f| !f.is_empty()) {
        Some(f) => Json(db::catalogo_modelos(&conn, f)?).into_response(),
        None => Json(db::catalogo_fabricantes(&conn)?).into_response(),
    })
}

fn id_valido(id: &str) -> bool {
    id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

async fn pacote(State(e): State<Arc<Estado>>, CaminhoUrl(id): CaminhoUrl<String>) -> R<Response> {
    if !id_valido(&id) {
        return Err(invalido("id inválido"));
    }
    let conn = e.conn.lock().unwrap();
    match db::manifesto(&conn, &id)? {
        Some(m) => Ok(Json(m).into_response()),
        None => Err(nao_achado("pacote não encontrado")),
    }
}

async fn servir_arquivo(caminho: PathBuf, req: Request, tipo: &str, nome: Option<String>) -> Response {
    let resp = tower_http::services::ServeFile::new_with_mime(&caminho, &tipo.parse().unwrap())
        .oneshot(req)
        .await;
    match resp {
        Ok(r) => {
            let mut r = r.map(Body::new);
            if let Some(n) = nome {
                if let Ok(v) = format!("attachment; filename=\"{n}\"").parse() {
                    r.headers_mut().insert(header::CONTENT_DISPOSITION, v);
                }
            }
            r
        }
        Err(e) => match e {},
    }
}

async fn arquivo(State(e): State<Arc<Estado>>, CaminhoUrl(sha): CaminhoUrl<String>, req: Request) -> R<Response> {
    if !id_valido(&sha) {
        return Err(invalido("sha256 inválido"));
    }
    let sha = sha.to_ascii_lowercase();
    let p = e.amb.dirs.blob(&sha);
    if !p.exists() {
        return Err(nao_achado("arquivo não encontrado"));
    }
    Ok(servir_arquivo(p, req, "application/octet-stream", None).await)
}

fn nome_seguro(s: &str) -> String {
    let n: String = s
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' { c } else { '_' })
        .collect();
    n.trim_matches('_').chars().take(80).collect()
}

async fn pacote_zip(State(e): State<Arc<Estado>>, CaminhoUrl(id): CaminhoUrl<String>, req: Request) -> R<Response> {
    if !id_valido(&id) {
        return Err(invalido("id inválido"));
    }
    let m = {
        let conn = e.conn.lock().unwrap();
        db::manifesto(&conn, &id)?.ok_or_else(|| nao_achado("pacote não encontrado"))?
    };
    let destino = e.amb.dirs.cache.join(format!("{id}.zip"));
    if !destino.exists() {
        let amb = e.amb.clone();
        let destino2 = destino.clone();
        let m2 = m.clone();
        tokio::task::spawn_blocking(move || montar_zip(&amb, &m2, &destino2))
            .await
            .map_err(|e| anyhow::anyhow!("{e}"))??;
    }
    let modelo = m.modelos.first().map(|x| x.nome.as_str()).unwrap_or("driver");
    let nome = format!("{}-{}-{}.zip", nome_seguro(&m.fabricante), nome_seguro(modelo), &id[..10]);
    Ok(servir_arquivo(destino, req, "application/zip", Some(nome)).await)
}

fn montar_zip(amb: &Ambiente, m: &mydriver_comum::ManifestoPacote, destino: &Path) -> anyhow::Result<()> {
    use zip::write::SimpleFileOptions;
    let tmp = destino.with_extension(format!("tmp{}", std::process::id()));
    let f = std::fs::File::create(&tmp)?;
    let mut z = zip::ZipWriter::new(f);
    for a in &m.arquivos {
        let op = SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .compression_level(Some(3))
            .large_file(a.tamanho >= u32::MAX as u64);
        z.start_file(a.caminho.as_str(), op)?;
        let mut src = std::fs::File::open(amb.dirs.blob(&a.sha256))?;
        std::io::copy(&mut src, &mut z)?;
    }
    // manifesto junto, para conferência manual
    z.start_file("mydriver-manifesto.json", SimpleFileOptions::default())?;
    z.write_all(serde_json::to_string_pretty(m)?.as_bytes())?;
    z.finish()?;
    std::fs::rename(&tmp, destino)?;
    Ok(())
}

async fn registrar_nao_encontrado(State(e): State<Arc<Estado>>, Json(v): Json<serde_json::Value>) -> R<StatusCode> {
    if v.to_string().len() > 64 * 1024 {
        return Err(invalido("grande demais"));
    }
    let conn = e.conn.lock().unwrap();
    db::registrar_nao_encontrado(&conn, &v)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn nao_encontrados(State(e): State<Arc<Estado>>) -> R<Json<Vec<serde_json::Value>>> {
    let conn = e.conn.lock().unwrap();
    Ok(Json(db::listar_nao_encontrados(&conn, 500)?))
}

async fn ingestoes(State(e): State<Arc<Estado>>) -> R<Json<Vec<db::Ingestao>>> {
    let conn = e.conn.lock().unwrap();
    Ok(Json(db::listar_ingestoes(&conn, 100)?))
}

async fn remover_pacote(State(e): State<Arc<Estado>>, CaminhoUrl(id): CaminhoUrl<String>) -> R<StatusCode> {
    if !id_valido(&id) {
        return Err(invalido("id inválido"));
    }
    let conn = e.conn.lock().unwrap();
    if db::remover_pacote(&conn, &id)? {
        let _ = std::fs::remove_file(e.amb.dirs.cache.join(format!("{id}.zip")));
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(nao_achado("pacote não encontrado"))
    }
}

// ------------------------------------------------------------------ envio pelo navegador

fn lote_valido(l: &str) -> bool {
    !l.is_empty() && l.len() <= 64 && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Caminho relativo seguro (sem `..`, sem raiz).
fn relativo_seguro(s: &str) -> Option<PathBuf> {
    let p = Path::new(s);
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::Normal(x) => out.push(x),
            Component::CurDir => {}
            _ => return None,
        }
    }
    if out.as_os_str().is_empty() {
        None
    } else {
        Some(out)
    }
}

#[derive(Deserialize)]
struct ConsultaEnvio {
    caminho: Option<String>,
    nome: Option<String>,
    /// Envio em pedaços: posição deste pedaço no arquivo.
    inicio: Option<u64>,
    /// Envio em pedaços: `1` no último pedaço.
    ultimo: Option<u8>,
    /// `1`: guardar também o instalador inteiro como aplicativo da marca.
    aplicativo: Option<u8>,
    /// Marca do aplicativo (se o .exe não disser).
    fabricante: Option<String>,
}

/// Recebe um arquivo (corpo bruto) dentro do lote `entrada/.lote-<lote>/`.
async fn envio_arquivo(
    State(e): State<Arc<Estado>>,
    CaminhoUrl(lote): CaminhoUrl<String>,
    Query(c): Query<ConsultaEnvio>,
    _h: HeaderMap,
    corpo: Body,
) -> R<StatusCode> {
    if !lote_valido(&lote) {
        return Err(invalido("lote inválido"));
    }
    let rel = c.caminho.as_deref().and_then(relativo_seguro).ok_or_else(|| invalido("caminho inválido"))?;
    let dir_lote = e.amb.dirs.entrada.join(format!(".lote-{lote}"));
    let destino = dir_lote.join(&rel);
    // Só o 1º pedaço cria pastas: um envio cancelado (lote apagado) não renasce.
    if matches!(c.inicio, None | Some(0)) {
        if let Some(p) = destino.parent() {
            tokio::fs::create_dir_all(p).await.map_err(anyhow::Error::from)?;
        }
    } else if !dir_lote.is_dir() {
        return Err(nao_achado("envio cancelado"));
    }
    let tmp = destino.with_file_name(format!(
        ".{}.parcial",
        destino.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()
    ));
    // Sem `inicio`: o arquivo inteiro num pedido só. Com `inicio`: um pedaço
    // (o Cloudflare recusa pedidos acima de 100 MB). Repetir um pedaço é seguro:
    // o que veio depois de `inicio` é descartado antes de gravar de novo.
    let mut f = match c.inicio {
        None | Some(0) => tokio::fs::File::create(&tmp).await.map_err(anyhow::Error::from)?,
        Some(inicio) => {
            let f = tokio::fs::OpenOptions::new().write(true).open(&tmp).await.map_err(|_| conflito(0))?;
            let tem = f.metadata().await.map_err(anyhow::Error::from)?.len();
            if tem < inicio {
                return Err(conflito(tem));
            }
            f.set_len(inicio).await.map_err(anyhow::Error::from)?;
            let mut f = f;
            f.seek(std::io::SeekFrom::Start(inicio)).await.map_err(anyhow::Error::from)?;
            f
        }
    };
    let mut fluxo = corpo.into_data_stream();
    while let Some(pedaco) = fluxo.next().await {
        let pedaco = pedaco.map_err(|e| invalido(&format!("envio interrompido: {e}")))?;
        f.write_all(&pedaco).await.map_err(anyhow::Error::from)?;
    }
    f.flush().await.map_err(anyhow::Error::from)?;
    drop(f);
    if c.inicio.is_none() || c.ultimo == Some(1) {
        tokio::fs::rename(&tmp, &destino).await.map_err(anyhow::Error::from)?;
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Fecha o lote: vira `entrada/<nome>` e entra na fila.
/// Senha de compactado protegido: vem no cabeçalho, para não ficar em logs de URL.
fn senha_do_pedido(h: &HeaderMap) -> Option<String> {
    h.get("x-senha").and_then(|v| v.to_str().ok()).map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

async fn envio_concluir(
    State(e): State<Arc<Estado>>,
    CaminhoUrl(lote): CaminhoUrl<String>,
    Query(c): Query<ConsultaEnvio>,
    h: HeaderMap,
) -> R<Json<serde_json::Value>> {
    if !lote_valido(&lote) {
        return Err(invalido("lote inválido"));
    }
    let dir_lote = e.amb.dirs.entrada.join(format!(".lote-{lote}"));
    if !dir_lote.is_dir() {
        return Err(nao_achado("lote não encontrado"));
    }
    // Instalador completo do fabricante (driver + configuração de Wi-Fi/rede):
    // uma cópia fica em Aplicativos, o original segue para a fila de drivers.
    let mut aplicativo = serde_json::Value::Null;
    if c.aplicativo == Some(1) {
        let e2 = e.clone();
        let dir = dir_lote.clone();
        let fab = c.fabricante.clone();
        aplicativo = tokio::task::spawn_blocking(move || guardar_instalador(&e2, &dir, fab))
            .await
            .map_err(anyhow::Error::from)?;
    }
    let nome = nome_seguro(c.nome.as_deref().unwrap_or(&lote));
    let nome = if nome.is_empty() || nome.starts_with('.') { lote.clone() } else { nome };
    let destino = fila::nome_livre(&e.amb.dirs.entrada, &nome);
    std::fs::rename(&dir_lote, &destino).map_err(anyhow::Error::from)?;
    let conn = e.conn.lock().unwrap();
    let id = db::enfileirar_com_senha(&conn, &destino.display().to_string(), senha_do_pedido(&h).as_deref())?;
    Ok(Json(serde_json::json!({ "ingestao": id, "pasta": destino.display().to_string(), "aplicativo": aplicativo })))
}

/// Copia o único arquivo do lote para Aplicativos. Devolve o aplicativo
/// guardado ou `{"aviso": ...}` (o driver segue para a fila de qualquer jeito).
fn guardar_instalador(e: &Estado, dir_lote: &Path, fabricante: Option<String>) -> serde_json::Value {
    let aviso = |m: String| serde_json::json!({ "aviso": m });
    let arquivos: Vec<PathBuf> = walkdir::WalkDir::new(dir_lote)
        .into_iter()
        .filter_map(|x| x.ok())
        .filter(|x| x.file_type().is_file() && !x.file_name().to_string_lossy().starts_with('.'))
        .map(|x| x.into_path())
        .collect();
    let [arq] = arquivos.as_slice() else {
        return aviso("guardar como aplicativo só vale para envio de um arquivo (o instalador)".into());
    };
    let nome = arq.file_name().unwrap_or_default().to_owned();
    let tmp_dir = e.amb.dirs.trabalho.join(format!("app-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&tmp_dir);
    let copia = tmp_dir.join(&nome);
    let r = (|| -> anyhow::Result<mydriver_comum::Aplicativo> {
        std::fs::copy(arq, &copia)?;
        let form = aplicativos::Formulario {
            fabricante,
            descricao: Some("Instalador completo do fabricante (driver e configuração de Wi-Fi/rede)".into()),
            ..Default::default()
        };
        let conn = e.conn.lock().unwrap();
        aplicativos::registrar(&e.amb, &conn, &copia, &form)
    })();
    let _ = std::fs::remove_dir_all(&tmp_dir);
    match r {
        Ok(a) => serde_json::to_value(a).unwrap_or_default(),
        Err(err) => aviso(format!("não guardei como aplicativo: {err:#}")),
    }
}

/// Devolve à fila o original de uma ingestão que falhou (guardado em falhas/),
/// com a senha nova do cabeçalho `x-senha`, se houver.
async fn repetir_ingestao(
    State(e): State<Arc<Estado>>,
    CaminhoUrl(id): CaminhoUrl<i64>,
    h: HeaderMap,
) -> R<Json<serde_json::Value>> {
    let conn = e.conn.lock().unwrap();
    let origem: Option<String> = conn
        .query_row("SELECT origem FROM ingestao WHERE id=?1", [id], |r| r.get(0))
        .optional()?;
    let origem = origem.ok_or_else(|| nao_achado("ingestão não encontrada"))?;
    // Antes da 0.2.1 não se anotava onde ficou: falhas/<mesmo nome>.
    let guardado = db::guardado_da_ingestao(&conn, id)?.map(PathBuf::from).unwrap_or_else(|| {
        e.amb.dirs.falhas.join(Path::new(&origem).file_name().unwrap_or_default())
    });
    if !guardado.starts_with(&e.amb.dirs.falhas) || !guardado.exists() {
        return Err(nao_achado("o original não está mais em falhas/; envie o arquivo de novo"));
    }
    let nome = guardado.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let destino = fila::nome_livre(&e.amb.dirs.entrada, &nome);
    std::fs::rename(&guardado, &destino).map_err(anyhow::Error::from)?;
    db::marcar_guardado(&conn, id, None)?;
    let novo = db::enfileirar_com_senha(&conn, &destino.display().to_string(), senha_do_pedido(&h).as_deref())?;
    Ok(Json(serde_json::json!({ "ingestao": novo })))
}

// ------------------------------------------------------------------ aplicativos

#[derive(Deserialize)]
struct ConsultaAplicativos {
    fabricante: Option<String>,
}

async fn listar_aplicativos(
    State(e): State<Arc<Estado>>,
    Query(c): Query<ConsultaAplicativos>,
) -> R<Json<Vec<mydriver_comum::Aplicativo>>> {
    let canon = c
        .fabricante
        .as_deref()
        .map(mydriver_comum::normalizar_fabricante)
        .filter(|f| !f.is_empty());
    let conn = e.conn.lock().unwrap();
    Ok(Json(db::aplicativos(&conn, canon.as_deref())?))
}

async fn baixar_aplicativo(
    State(e): State<Arc<Estado>>,
    CaminhoUrl(sha): CaminhoUrl<String>,
    req: Request,
) -> R<Response> {
    if !id_valido(&sha) {
        return Err(invalido("sha256 inválido"));
    }
    let sha = sha.to_ascii_lowercase();
    let a = {
        let conn = e.conn.lock().unwrap();
        db::aplicativo(&conn, &sha)?
    };
    let a = a.ok_or_else(|| nao_achado("aplicativo não encontrado"))?;
    let p = e.amb.dirs.blob(&sha);
    if !p.exists() {
        return Err(nao_achado("arquivo do aplicativo sumiu do servidor"));
    }
    Ok(servir_arquivo(p, req, "application/octet-stream", Some(nome_seguro(&a.arquivo))).await)
}

#[derive(Deserialize)]
struct FormAplicativo {
    fabricante: Option<String>,
    nome: Option<String>,
    versao: Option<String>,
    descricao: Option<String>,
}

/// Fecha o lote como aplicativo(s) da marca, em vez de mandar para a fila de drivers.
async fn envio_aplicativo(
    State(e): State<Arc<Estado>>,
    CaminhoUrl(lote): CaminhoUrl<String>,
    Query(c): Query<FormAplicativo>,
) -> R<Json<Vec<mydriver_comum::Aplicativo>>> {
    if !lote_valido(&lote) {
        return Err(invalido("lote inválido"));
    }
    let dir_lote = e.amb.dirs.entrada.join(format!(".lote-{lote}"));
    if !dir_lote.is_dir() {
        return Err(nao_achado("lote não encontrado"));
    }
    let arquivos: Vec<PathBuf> = walkdir::WalkDir::new(&dir_lote)
        .into_iter()
        .filter_map(|x| x.ok())
        .filter(|x| x.file_type().is_file() && !x.file_name().to_string_lossy().starts_with('.'))
        .map(|x| x.into_path())
        .collect();
    if arquivos.is_empty() {
        let _ = std::fs::remove_dir_all(&dir_lote);
        return Err(invalido("nenhum arquivo recebido"));
    }
    // Nome e versão só valem quando vem um arquivo só.
    let um = arquivos.len() == 1;
    let form = aplicativos::Formulario {
        fabricante: c.fabricante,
        nome: if um { c.nome } else { None },
        versao: if um { c.versao } else { None },
        descricao: c.descricao,
    };
    let e2 = e.clone();
    let r = tokio::task::spawn_blocking(move || -> Result<Vec<mydriver_comum::Aplicativo>, ErroApi> {
        let conn = e2.conn.lock().unwrap();
        let mut feitos = vec![];
        let mut erro = None;
        for a in &arquivos {
            match aplicativos::registrar(&e2.amb, &conn, a, &form) {
                Ok(x) => {
                    tracing::info!("aplicativo {} ({}) guardado: {}", x.nome, x.fabricante, x.arquivo);
                    feitos.push(x)
                }
                Err(err) => erro = Some(format!("{err:#}")),
            }
        }
        let _ = std::fs::remove_dir_all(&dir_lote);
        match erro {
            Some(m) if feitos.is_empty() => Err(invalido(&m)),
            _ => Ok(feitos),
        }
    })
    .await
    .map_err(anyhow::Error::from)??;
    Ok(Json(r))
}

async fn remover_aplicativo(State(e): State<Arc<Estado>>, CaminhoUrl(sha): CaminhoUrl<String>) -> R<StatusCode> {
    if !id_valido(&sha) {
        return Err(invalido("sha256 inválido"));
    }
    let sha = sha.to_ascii_lowercase();
    let conn = e.conn.lock().unwrap();
    match db::remover_aplicativo(&conn, &sha)? {
        Some(apagar) => {
            if apagar {
                let _ = std::fs::remove_file(e.amb.dirs.blob(&sha));
            }
            Ok(StatusCode::NO_CONTENT)
        }
        None => Err(nao_achado("aplicativo não encontrado")),
    }
}

/// Cancela um envio pela metade: apaga o que já chegou.
async fn cancelar_envio(State(e): State<Arc<Estado>>, CaminhoUrl(lote): CaminhoUrl<String>) -> R<StatusCode> {
    if !lote_valido(&lote) {
        return Err(invalido("lote inválido"));
    }
    let dir = e.amb.dirs.entrada.join(format!(".lote-{lote}"));
    if dir.is_dir() {
        tokio::fs::remove_dir_all(&dir).await.map_err(anyhow::Error::from)?;
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Cancela uma ingestão: na fila, sai na hora; em andamento, para as
/// ferramentas de extração e o arquivo enviado é apagado.
async fn cancelar_ingestao(State(e): State<Arc<Estado>>, CaminhoUrl(id): CaminhoUrl<i64>) -> R<Json<serde_json::Value>> {
    let conn = e.conn.lock().unwrap();
    match db::status_ingestao(&conn, id)?.as_deref() {
        Some("pendente") => {
            if let Some(origem) = db::cancelar_pendente(&conn, id)? {
                let p = PathBuf::from(origem);
                if p.starts_with(&e.amb.dirs.entrada) {
                    fila::remover(&p);
                }
            }
            Ok(Json(serde_json::json!({ "status": "cancelada" })))
        }
        Some("processando") => {
            crate::cancelar::pedir();
            Ok(Json(serde_json::json!({ "status": "cancelando" })))
        }
        Some(_) => Err(invalido("essa ingestão já terminou")),
        None => Err(nao_achado("ingestão não encontrada")),
    }
}
