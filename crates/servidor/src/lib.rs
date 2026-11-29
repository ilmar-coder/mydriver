//! MyDriver servidor: biblioteca de drivers de impressora.

pub mod api;
pub mod aplicativos;
pub mod busca;
pub mod catalogo;
pub mod config;
pub mod db;
pub mod extrair;
pub mod fila;
pub mod inf;
pub mod ingerir;

use anyhow::Result;
use config::{Config, Diretorios};
use extrair::Ferramentas;

pub const VERSAO: &str = env!("CARGO_PKG_VERSION");

/// Tudo que a ingestão e a API precisam saber do ambiente.
pub struct Ambiente {
    pub cfg: Config,
    pub dirs: Diretorios,
    pub ferramentas: Ferramentas,
}

impl Ambiente {
    pub fn novo(cfg: Config) -> Result<Ambiente> {
        let dirs = Diretorios::criar(&cfg.dados)?;
        Ok(Ambiente { cfg, dirs, ferramentas: Ferramentas::detectar() })
    }
}
