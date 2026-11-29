//! Conversa com o servidor MyDriver e baixa pacotes conferindo cada arquivo.

use mydriver_comum::{id_pacote, Aplicativo, ManifestoPacote, PedidoBusca, RespostaBusca};
use serde::{Deserialize, Serialize};
use sha2::Digest;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Config {
    /// Ex.: http://192.168.0.10:8640 ou https://drivers.meudominio.com
    pub servidor: String,
    pub token: String,
}

pub fn pasta_dados() -> PathBuf {
    let base = if cfg!(windows) {
        std::env::var_os("APPDATA").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Library/Application Support"))
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
    };
    base.unwrap_or_else(std::env::temp_dir).join("MyDriver")
}

impl Config {
    fn caminho() -> PathBuf {
        pasta_dados().join("config.json")
    }
    pub fn carregar() -> Config {
        std::fs::read_to_string(Self::caminho()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }
    pub fn salvar(&self) -> Result<(), String> {
        let p = Self::caminho();
        std::fs::create_dir_all(p.parent().unwrap()).map_err(|e| e.to_string())?;
        std::fs::write(&p, serde_json::to_string_pretty(self).unwrap()).map_err(|e| e.to_string())
    }
    pub fn base(&self) -> String {
        let s = self.servidor.trim().trim_end_matches('/');
        if s.starts_with("http://") || s.starts_with("https://") {
            return s.to_string();
        }
        // IP, porta ou nome da rede local: http. Domínio na internet: https.
        let host = s.split('/').next().unwrap_or("");
        let local = host.contains(':')
            || host.parse::<std::net::IpAddr>().is_ok()
            || host.eq_ignore_ascii_case("localhost")
            || host.ends_with(".local")
            || !host.contains('.');
        format!("{}://{s}", if local { "http" } else { "https" })
    }
}

#[cfg(test)]
mod testes {
    use super::Config;

    fn base(s: &str) -> String {
        Config { servidor: s.into(), token: String::new() }.base()
    }

    #[test]
    fn escolhe_http_ou_https() {
        assert_eq!(base("192.168.0.69:8640"), "http://192.168.0.69:8640");
        assert_eq!(base("192.168.0.69"), "http://192.168.0.69");
        assert_eq!(base("raspberrypi.local:8640/"), "http://raspberrypi.local:8640");
        assert_eq!(base("download.ilmar.com.br/mydriver/"), "https://download.ilmar.com.br/mydriver");
        assert_eq!(base("http://download.ilmar.com.br/mydriver"), "http://download.ilmar.com.br/mydriver");
    }
}

fn agente() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(std::time::Duration::from_secs(8)))
        .user_agent(concat!("MyDriver/", env!("CARGO_PKG_VERSION")))
        .build()
        .into()
}

fn erro(e: ureq::Error) -> String {
    match e {
        ureq::Error::StatusCode(401) => "token recusado pelo servidor (confira em Configurações)".into(),
        ureq::Error::StatusCode(404) => "não encontrado no servidor".into(),
        ureq::Error::StatusCode(c) => format!("o servidor respondeu {c}"),
        outro => format!("sem conexão com o servidor ({outro})"),
    }
}

pub fn testar(cfg: &Config) -> Result<String, String> {
    let mut r = agente()
        .get(format!("{}/api/v1/estatisticas", cfg.base()))
        .header("Authorization", format!("Bearer {}", cfg.token))
        .call()
        .map_err(erro)?;
    let v: serde_json::Value = r.body_mut().read_json().map_err(|e| e.to_string())?;
    Ok(format!(
        "Conectado: {} pacotes, {} modelos no acervo",
        v["pacotes"].as_i64().unwrap_or(0),
        v["modelos_distintos"].as_i64().unwrap_or(0)
    ))
}

pub fn buscar(cfg: &Config, pedido: &PedidoBusca) -> Result<RespostaBusca, String> {
    let mut r = agente()
        .post(format!("{}/api/v1/buscar", cfg.base()))
        .header("Authorization", format!("Bearer {}", cfg.token))
        .send_json(pedido)
        .map_err(erro)?;
    r.body_mut().read_json().map_err(|e| e.to_string())
}

pub fn avisar_nao_encontrado(cfg: &Config, pedido: &PedidoBusca) {
    let _ = agente()
        .post(format!("{}/api/v1/nao-encontrado", cfg.base()))
        .header("Authorization", format!("Bearer {}", cfg.token))
        .send_json(pedido);
}

pub fn manifesto(cfg: &Config, id: &str) -> Result<ManifestoPacote, String> {
    let mut r = agente()
        .get(format!("{}/api/v1/pacotes/{id}", cfg.base()))
        .header("Authorization", format!("Bearer {}", cfg.token))
        .call()
        .map_err(erro)?;
    r.body_mut().read_json().map_err(|e| e.to_string())
}

fn sha256_arquivo(p: &Path) -> Option<String> {
    let mut f = std::fs::File::open(p).ok()?;
    let mut h = sha2::Sha256::new();
    let mut buf = vec![0u8; 256 << 10];
    loop {
        let n = f.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Some(hex::encode(h.finalize()))
}

/// Baixa o pacote para `pacotes/<id>/`, conferindo o SHA-256 de cada arquivo
/// e o ID do pacote. Arquivos que já estão certos no cache não são baixados de novo.
pub fn baixar_pacote(
    cfg: &Config,
    m: &ManifestoPacote,
    progresso: &mut dyn FnMut(String),
) -> Result<PathBuf, String> {
    if id_pacote(&m.arquivos) != m.id {
        return Err("lista de arquivos do pacote não confere com o ID (servidor adulterado?)".into());
    }
    let destino = pasta_dados().join("pacotes").join(&m.id);
    std::fs::create_dir_all(&destino).map_err(|e| e.to_string())?;
    let total: u64 = m.arquivos.iter().map(|a| a.tamanho).sum();
    let mut feito = 0u64;
    for a in &m.arquivos {
        let rel = Path::new(&a.caminho);
        if rel.components().any(|c| !matches!(c, std::path::Component::Normal(_))) {
            return Err(format!("caminho inválido no pacote: {}", a.caminho));
        }
        let alvo = destino.join(rel);
        if sha256_arquivo(&alvo).as_deref() == Some(a.sha256.as_str()) {
            feito += a.tamanho;
            continue;
        }
        progresso(format!("Baixando {} ({} de {} KB)", a.caminho, feito / 1024, total / 1024));
        if let Some(p) = alvo.parent() {
            std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
        }
        let mut r = agente()
            .get(format!("{}/api/v1/arquivos/{}", cfg.base(), a.sha256))
            .header("Authorization", format!("Bearer {}", cfg.token))
            .call()
            .map_err(erro)?;
        let mut leitor = r.body_mut().with_config().limit(4 << 30).reader();
        let tmp = alvo.with_extension("parcial");
        let mut f = std::fs::File::create(&tmp).map_err(|e| e.to_string())?;
        let mut h = sha2::Sha256::new();
        let mut buf = vec![0u8; 256 << 10];
        loop {
            let n = leitor.read(&mut buf).map_err(|e| format!("download interrompido: {e}"))?;
            if n == 0 {
                break;
            }
            h.update(&buf[..n]);
            f.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        }
        drop(f);
        let obtido = hex::encode(h.finalize());
        if obtido != a.sha256 {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("{} chegou corrompido (SHA-256 não confere)", a.caminho));
        }
        std::fs::rename(&tmp, &alvo).map_err(|e| e.to_string())?;
        feito += a.tamanho;
    }
    progresso(format!("Pacote conferido: {} arquivos, SHA-256 ok", m.arquivos.len()));
    Ok(destino)
}

/// Aplicativos guardados para a marca (utilitários, configuração de rede...).
pub fn aplicativos(cfg: &Config, fabricante: &str) -> Result<Vec<Aplicativo>, String> {
    let mut r = agente()
        .get(format!("{}/api/v1/aplicativos", cfg.base()))
        .query("fabricante", fabricante)
        .header("Authorization", format!("Bearer {}", cfg.token))
        .call()
        .map_err(erro)?;
    r.body_mut().read_json().map_err(|e| e.to_string())
}

/// Baixa o instalador para `aplicativos/<sha>/<arquivo>`, conferindo o SHA-256.
pub fn baixar_aplicativo(cfg: &Config, a: &Aplicativo, progresso: &mut dyn FnMut(String)) -> Result<PathBuf, String> {
    let nome: String = a
        .arquivo
        .chars()
        .map(|c| if c.is_alphanumeric() || " ._-()".contains(c) { c } else { '_' })
        .collect();
    let nome = nome.trim_start_matches('.').to_string();
    let nome = if nome.is_empty() { format!("{}.exe", &a.sha256[..12]) } else { nome };
    let destino = pasta_dados().join("aplicativos").join(&a.sha256);
    std::fs::create_dir_all(&destino).map_err(|e| e.to_string())?;
    let alvo = destino.join(&nome);
    if sha256_arquivo(&alvo).as_deref() == Some(a.sha256.as_str()) {
        progresso(format!("{nome} já estava baixado (SHA-256 ok)"));
        return Ok(alvo);
    }
    progresso(format!("Baixando {nome} ({} MB)...", a.tamanho / 1_000_000));
    let mut r = agente()
        .get(format!("{}/api/v1/aplicativos/{}/baixar", cfg.base(), a.sha256))
        .header("Authorization", format!("Bearer {}", cfg.token))
        .call()
        .map_err(erro)?;
    let mut leitor = r.body_mut().with_config().limit(8 << 30).reader();
    let tmp = alvo.with_extension("parcial");
    let mut f = std::fs::File::create(&tmp).map_err(|e| e.to_string())?;
    let mut h = sha2::Sha256::new();
    let mut buf = vec![0u8; 256 << 10];
    let mut feito = 0u64;
    let mut aviso = 0u64;
    loop {
        let n = leitor.read(&mut buf).map_err(|e| format!("download interrompido: {e}"))?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
        f.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        feito += n as u64;
        if feito - aviso >= 20_000_000 {
            aviso = feito;
            progresso(format!("{} de {} MB", feito / 1_000_000, a.tamanho / 1_000_000));
        }
    }
    drop(f);
    if hex::encode(h.finalize()) != a.sha256 {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("{nome} chegou corrompido (SHA-256 não confere)"));
    }
    std::fs::rename(&tmp, &alvo).map_err(|e| e.to_string())?;
    progresso(format!("{nome} conferido (SHA-256 ok)"));
    Ok(alvo)
}
