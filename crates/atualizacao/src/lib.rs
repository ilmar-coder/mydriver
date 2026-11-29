//! Atualização do MyDriver (app e servidor) pelas Releases do GitHub.
//!
//! Cada versão publicada é uma tag `vX.Y.Z`; o CI anexa um arquivo por
//! plataforma e o GitHub informa o SHA-256 de cada um (`digest`). O
//! programa só troca o executável se o hash conferir.
//!
//! * Windows (x64/x86): troca o `.exe` em uso e reinicia.
//! * macOS: troca o `MyDriver.app` inteiro e reabre.
//! * Linux: troca o binário se a pasta permitir; instalado por RPM,
//!   mostra o comando `dnf` (precisa de root).
//! * Servidor (Raspberry): troca o binário; o systemd reinicia o serviço.

use serde_json::Value;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// Repositório consultado (pode ser trocado na compilação com MYDRIVER_REPO).
pub const REPO: &str = match option_env!("MYDRIVER_REPO") {
    Some(r) => r,
    None => "ilmar-coder/mydriver",
};

#[derive(Debug, Clone)]
pub struct Asset {
    pub nome: String,
    pub url: String,
    pub sha256: Option<String>,
    pub tamanho: u64,
}

#[derive(Debug, Clone)]
pub struct Release {
    pub versao: String,
    pub pagina: String,
    pub notas: String,
    pub assets: Vec<Asset>,
}

pub fn versao_atual() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

fn partes(v: &str) -> Vec<u64> {
    v.trim_start_matches(['v', 'V']).split(['.', '-']).map(|p| p.parse().unwrap_or(0)).collect()
}

/// `a` é mais nova que `b`?
pub fn mais_nova(a: &str, b: &str) -> bool {
    let (a, b) = (partes(a), partes(b));
    for i in 0..a.len().max(b.len()) {
        let (x, y) = (a.get(i).copied().unwrap_or(0), b.get(i).copied().unwrap_or(0));
        if x != y {
            return x > y;
        }
    }
    false
}

fn agente() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(60)))
        .user_agent(concat!("MyDriver/", env!("CARGO_PKG_VERSION")))
        .build()
        .into()
}

pub fn ler_release(v: &Value) -> Option<Release> {
    let tag = v["tag_name"].as_str()?;
    let assets = v["assets"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| {
                    Some(Asset {
                        nome: x["name"].as_str()?.to_string(),
                        url: x["browser_download_url"].as_str()?.to_string(),
                        sha256: x["digest"].as_str().and_then(|d| d.strip_prefix("sha256:")).map(|d| d.to_lowercase()),
                        tamanho: x["size"].as_u64().unwrap_or(0),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Some(Release {
        versao: tag.trim_start_matches('v').to_string(),
        pagina: v["html_url"].as_str().unwrap_or("").to_string(),
        notas: v["body"].as_str().unwrap_or("").to_string(),
        assets,
    })
}

/// Consulta a última versão publicada. `Ok(None)` = já está atualizado.
pub fn verificar() -> Result<Option<Release>, String> {
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let mut resp = agente().get(&url).header("Accept", "application/vnd.github+json").call().map_err(|e| match e {
        ureq::Error::StatusCode(404) => "ainda não há versões publicadas".to_string(),
        outro => format!("sem conexão com o GitHub ({outro})"),
    })?;
    let texto = resp.body_mut().read_to_string().map_err(|e| e.to_string())?;
    let v: Value = serde_json::from_str(&texto).map_err(|e| e.to_string())?;
    let r = ler_release(&v).ok_or("resposta inesperada do GitHub")?;
    Ok(mais_nova(&r.versao, versao_atual()).then_some(r))
}

/// Baixa um arquivo conferindo o SHA-256 informado pelo GitHub.
/// Sem hash publicado, recusa: nunca instala algo não verificado.
pub fn baixar(asset: &Asset, destino: &Path, progresso: &mut dyn FnMut(u64, u64)) -> Result<(), String> {
    use sha2::Digest;
    let esperado = asset.sha256.as_ref().ok_or("a versão publicada não informa SHA-256; atualização recusada")?;
    let mut resp = agente().get(&asset.url).call().map_err(|e| format!("download falhou: {e}"))?;
    let mut leitor = resp.body_mut().with_config().limit(1 << 30).reader();
    let tmp = destino.with_extension("parcial");
    let mut f = std::fs::File::create(&tmp).map_err(|e| format!("não consegui gravar {}: {e}", tmp.display()))?;
    let mut h = sha2::Sha256::new();
    let mut buf = vec![0u8; 256 << 10];
    let mut feito = 0u64;
    loop {
        let n = leitor.read(&mut buf).map_err(|e| format!("download interrompido: {e}"))?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
        f.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        feito += n as u64;
        progresso(feito, asset.tamanho);
    }
    f.sync_all().map_err(|e| e.to_string())?;
    drop(f);
    let obtido = hex::encode(h.finalize());
    if &obtido != esperado {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("arquivo corrompido (SHA-256 {obtido} diferente de {esperado})"));
    }
    std::fs::rename(&tmp, destino).map_err(|e| e.to_string())
}

// ------------------------------------------------------------------ nomes dos arquivos publicados

/// Nome do arquivo do app para esta plataforma (mesmo nome que o CI publica).
pub fn nome_asset_app() -> Option<&'static str> {
    if cfg!(all(windows, target_arch = "x86_64")) {
        Some("MyDriver-windows-x64.exe")
    } else if cfg!(all(windows, target_arch = "x86")) {
        Some("MyDriver-windows-x86.exe")
    } else if cfg!(target_os = "macos") {
        Some("MyDriver-macos-universal.zip")
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Some("mydriver-linux-x86_64")
    } else {
        None
    }
}

pub fn nome_asset_servidor() -> Option<&'static str> {
    if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        Some("mydriver-servidor-linux-arm64")
    } else if cfg!(all(target_os = "linux", target_arch = "arm")) {
        Some("mydriver-servidor-linux-armv7")
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Some("mydriver-servidor-linux-x86_64")
    } else {
        None
    }
}

pub fn asset_app(r: &Release) -> Option<&Asset> {
    let n = nome_asset_app()?;
    r.assets.iter().find(|a| a.nome == n)
}

pub fn asset_servidor(r: &Release) -> Option<&Asset> {
    let n = nome_asset_servidor()?;
    r.assets.iter().find(|a| a.nome == n)
}

// ------------------------------------------------------------------ instalação

/// Instalado por pacote do sistema (RPM em /usr/bin)? Aí quem atualiza é o `dnf`.
pub fn instalado_pelo_sistema() -> bool {
    cfg!(target_os = "linux")
        && std::env::current_exe().map(|p| p.starts_with("/usr/bin") || p.starts_with("/usr/lib")).unwrap_or(false)
}

/// Comando para atualizar quando a instalação foi por RPM.
pub fn comando_rpm(r: &Release) -> Option<String> {
    let a = r.assets.iter().find(|a| a.nome.ends_with(".x86_64.rpm"))?;
    Some(format!("sudo dnf install {}", a.url))
}

/// Pode se atualizar sozinho aqui? `Err` explica por quê não.
pub fn pode_atualizar_sozinho() -> Result<(), String> {
    if instalado_pelo_sistema() {
        return Err("instalado pelo RPM: atualize com o dnf".into());
    }
    if nome_asset_app().is_none() {
        return Err("plataforma sem atualização automática".into());
    }
    Ok(())
}

/// Troca o executável em uso pelo arquivo baixado (já verificado).
fn trocar_executavel(novo: &Path) -> Result<PathBuf, String> {
    let atual = std::env::current_exe().map_err(|e| e.to_string())?;
    #[cfg(windows)]
    {
        // O Windows deixa renomear um .exe em execução, mas não sobrescrever.
        let antigo = atual.with_extension("old.exe");
        let _ = std::fs::remove_file(&antigo);
        std::fs::rename(&atual, &antigo).map_err(|e| format!("não consegui trocar o executável: {e}"))?;
        if let Err(e) = std::fs::copy(novo, &atual) {
            let _ = std::fs::rename(&antigo, &atual);
            return Err(format!("não consegui gravar a nova versão: {e}"));
        }
        let _ = std::fs::remove_file(novo);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let tmp = atual.with_extension("novo");
        std::fs::copy(novo, &tmp).map_err(|e| format!("sem permissão para gravar em {}: {e}", tmp.display()))?;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?;
        // rename é atômico e funciona com o programa aberto
        std::fs::rename(&tmp, &atual).map_err(|e| e.to_string())?;
        let _ = std::fs::remove_file(novo);
    }
    Ok(atual)
}

/// Baixa e instala um executável único (Windows, Linux, servidor).
pub fn atualizar_binario(asset: &Asset, progresso: &mut dyn FnMut(u64, u64)) -> Result<PathBuf, String> {
    let atual = std::env::current_exe().map_err(|e| e.to_string())?;
    let baixado = atual.with_extension("baixado");
    baixar(asset, &baixado, progresso)?;
    let r = trocar_executavel(&baixado);
    let _ = std::fs::remove_file(&baixado);
    r
}

/// macOS: pasta `MyDriver.app` que contém o executável atual.
pub fn pacote_app_macos() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let app = exe.parent()?.parent()?.parent()?.to_path_buf();
    app.extension().is_some_and(|e| e == "app").then_some(app)
}

/// macOS: baixa o `.zip` com o `.app`, confere, e troca o app inteiro.
pub fn atualizar_app_macos(asset: &Asset, progresso: &mut dyn FnMut(u64, u64)) -> Result<PathBuf, String> {
    let app = pacote_app_macos().ok_or("o MyDriver não está rodando de dentro de um MyDriver.app")?;
    let pai = app.parent().ok_or("pasta do app inválida")?;
    let trabalho = std::env::temp_dir().join(format!("mydriver-atualizacao-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&trabalho);
    std::fs::create_dir_all(&trabalho).map_err(|e| e.to_string())?;
    let zip = trabalho.join("MyDriver.zip");
    baixar(asset, &zip, progresso)?;
    let st = std::process::Command::new("/usr/bin/ditto")
        .args(["-x", "-k"])
        .arg(&zip)
        .arg(&trabalho)
        .status()
        .map_err(|e| e.to_string())?;
    if !st.success() {
        return Err("não consegui abrir o .zip da nova versão".into());
    }
    let novo = trabalho.join("MyDriver.app");
    if !novo.is_dir() {
        return Err("o .zip não traz o MyDriver.app".into());
    }
    let antigo = pai.join("MyDriver.app.old");
    let _ = std::fs::remove_dir_all(&antigo);
    std::fs::rename(&app, &antigo).map_err(|e| format!("sem permissão para trocar {}: {e}", app.display()))?;
    if let Err(e) = std::fs::rename(&novo, &app).or_else(|_| {
        // pastas em volumes diferentes: copia
        std::process::Command::new("/usr/bin/ditto").arg(&novo).arg(&app).status().map(|_| ())
    }) {
        let _ = std::fs::rename(&antigo, &app);
        return Err(format!("não consegui instalar a nova versão: {e}"));
    }
    let _ = std::fs::remove_dir_all(&antigo);
    let _ = std::fs::remove_dir_all(&trabalho);
    Ok(app)
}

/// Baixa e instala a versão do app para esta plataforma.
pub fn atualizar_app(r: &Release, progresso: &mut dyn FnMut(u64, u64)) -> Result<PathBuf, String> {
    pode_atualizar_sozinho()?;
    let a = asset_app(r).ok_or_else(|| format!("a versão {} não tem arquivo para esta plataforma", r.versao))?;
    if cfg!(target_os = "macos") {
        atualizar_app_macos(a, progresso)
    } else {
        atualizar_binario(a, progresso)
    }
}

/// Abre a versão nova (o `caminho` devolvido por `atualizar_app`) e encerra esta.
pub fn reiniciar(caminho: &Path) -> ! {
    if cfg!(target_os = "macos") && caminho.extension().is_some_and(|e| e == "app") {
        let _ = std::process::Command::new("/usr/bin/open").arg("-n").arg(caminho).spawn();
    } else {
        let _ = std::process::Command::new(caminho).spawn();
    }
    std::process::exit(0);
}

/// Apaga o executável antigo que uma atualização anterior deixou (Windows).
pub fn limpar_antigo() {
    if let Ok(me) = std::env::current_exe() {
        let _ = std::fs::remove_file(me.with_extension("old.exe"));
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn compara_versoes() {
        assert!(mais_nova("0.2.0", "0.1.1"));
        assert!(mais_nova("v1.0.0", "0.9.9"));
        assert!(mais_nova("0.1.10", "0.1.9"));
        assert!(!mais_nova("0.1.1", "0.1.1"));
        assert!(!mais_nova("0.1.0", "0.1.1"));
    }

    #[test]
    fn le_release_do_github() {
        let v = serde_json::json!({
            "tag_name": "v0.2.0", "html_url": "https://github.com/x/y/releases/tag/v0.2.0", "body": "notas",
            "assets": [
                {"name": "MyDriver-windows-x64.exe", "browser_download_url": "https://x/a.exe", "size": 10, "digest": "sha256:ABCDEF"},
                {"name": "mydriver-0.2.0-1.x86_64.rpm", "browser_download_url": "https://x/a.rpm", "size": 10}
            ]
        });
        let r = ler_release(&v).unwrap();
        assert_eq!(r.versao, "0.2.0");
        assert_eq!(r.assets[0].sha256.as_deref(), Some("abcdef"));
        assert_eq!(r.assets[1].sha256, None);
        assert_eq!(comando_rpm(&r).unwrap(), "sudo dnf install https://x/a.rpm");
    }

    #[test]
    fn recusa_sem_hash() {
        let a = Asset { nome: "x".into(), url: "https://exemplo.invalid/x".into(), sha256: None, tamanho: 0 };
        let destino = std::env::temp_dir().join("mydriver-teste-sem-hash");
        assert!(baixar(&a, &destino, &mut |_, _| {}).unwrap_err().contains("SHA-256"));
    }
}
