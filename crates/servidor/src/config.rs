//! Configuração (`config.toml`) e pastas de dados.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

fn endereco_padrao() -> String {
    "0.0.0.0:8640".into()
}
fn classes_padrao() -> Vec<String> {
    vec!["Printer".into(), "Image".into()]
}
fn verdadeiro() -> bool {
    true
}
fn limite_padrao() -> u64 {
    100
}
fn profundidade_padrao() -> u32 {
    5
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    /// Pasta onde ficam banco, arquivos e a caixa de entrada.
    pub dados: PathBuf,
    #[serde(default = "endereco_padrao")]
    pub endereco: String,
    /// Classes de driver aceitas (`Printer`, `Image` = scanners).
    #[serde(default = "classes_padrao")]
    pub classes: Vec<String>,
    /// Apagar da caixa de entrada o que foi indexado com sucesso.
    /// Se `false`, move para `processados/`.
    #[serde(default = "verdadeiro")]
    pub apagar_original: bool,
    /// Espaço máximo que a extração de um envio pode ocupar.
    #[serde(default = "limite_padrao")]
    pub limite_extracao_gb: u64,
    /// Quantos níveis de arquivo dentro de arquivo abrir.
    #[serde(default = "profundidade_padrao")]
    pub profundidade_maxima: u32,
    #[serde(default)]
    pub tokens: Tokens,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Tokens {
    /// Envia, apaga e vê a fila.
    #[serde(default)]
    pub admin: String,
    /// Só busca e baixa (um por técnico/app).
    #[serde(default)]
    pub tecnicos: Vec<String>,
}

impl Config {
    pub fn nova(dados: PathBuf) -> Config {
        Config {
            dados,
            endereco: endereco_padrao(),
            classes: classes_padrao(),
            apagar_original: true,
            limite_extracao_gb: limite_padrao(),
            profundidade_maxima: profundidade_padrao(),
            tokens: Tokens { admin: gerar_token(), tecnicos: vec![gerar_token()] },
        }
    }

    pub fn carregar(caminho: &Path) -> Result<Config> {
        let txt = std::fs::read_to_string(caminho)
            .with_context(|| format!("não consegui ler {}", caminho.display()))?;
        let cfg: Config = toml::from_str(&txt).with_context(|| format!("config inválida em {}", caminho.display()))?;
        Ok(cfg)
    }

    pub fn salvar(&self, caminho: &Path) -> Result<()> {
        if let Some(p) = caminho.parent() {
            std::fs::create_dir_all(p)?;
        }
        std::fs::write(caminho, toml::to_string_pretty(self)?)?;
        Ok(())
    }

    /// Procura a config: `--config`, `$MYDRIVER_CONFIG`, `./mydriver.toml`,
    /// `/etc/mydriver/servidor.toml`.
    pub fn localizar(explicito: Option<&Path>) -> PathBuf {
        if let Some(p) = explicito {
            return p.to_path_buf();
        }
        if let Ok(p) = std::env::var("MYDRIVER_CONFIG") {
            return PathBuf::from(p);
        }
        let local = PathBuf::from("mydriver-servidor.toml");
        if local.exists() {
            return local;
        }
        PathBuf::from("/etc/mydriver/servidor.toml")
    }
}

pub fn gerar_token() -> String {
    use rand::RngCore;
    let mut b = [0u8; 24];
    rand::thread_rng().fill_bytes(&mut b);
    hex::encode(b)
}

#[derive(Debug, Clone)]
pub struct Diretorios {
    pub raiz: PathBuf,
    pub banco: PathBuf,
    pub blobs: PathBuf,
    pub entrada: PathBuf,
    pub trabalho: PathBuf,
    pub cache: PathBuf,
    pub falhas: PathBuf,
    pub processados: PathBuf,
}

impl Diretorios {
    pub fn criar(raiz: &Path) -> Result<Diretorios> {
        let d = Diretorios {
            raiz: raiz.to_path_buf(),
            banco: raiz.join("mydriver.sqlite"),
            blobs: raiz.join("arquivos"),
            entrada: raiz.join("entrada"),
            trabalho: raiz.join("trabalho"),
            cache: raiz.join("cache"),
            falhas: raiz.join("falhas"),
            processados: raiz.join("processados"),
        };
        for p in [&d.raiz, &d.blobs, &d.entrada, &d.trabalho, &d.cache, &d.falhas, &d.processados] {
            std::fs::create_dir_all(p).with_context(|| format!("não consegui criar {}", p.display()))?;
        }
        Ok(d)
    }

    /// Onde fica guardado um arquivo pelo seu SHA-256: `arquivos/ab/abcd...`.
    pub fn blob(&self, sha256: &str) -> PathBuf {
        self.blobs.join(&sha256[..2]).join(sha256)
    }
}
