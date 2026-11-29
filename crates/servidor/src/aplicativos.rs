//! Aplicativos das marcas (utilitários de scanner, configuração de rede...):
//! guardados inteiros, como o fabricante distribui, por marca.

use crate::{db, Ambiente};
use anyhow::{bail, Context, Result};
use mydriver_comum::{normalizar_fabricante, Aplicativo};
use rusqlite::Connection;
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::Path;

/// O que o próprio .exe/.msi diz de si (recurso de versão do Windows).
#[derive(Debug, Default, PartialEq)]
pub struct InfoVersao {
    pub empresa: Option<String>,
    pub produto: Option<String>,
    pub descricao: Option<String>,
    pub versao: Option<String>,
}

fn utf16(s: &str) -> Vec<u8> {
    s.encode_utf16().flat_map(|c| c.to_le_bytes()).collect()
}

fn achar(h: &[u8], agulha: &[u8], de: usize) -> Option<usize> {
    if de >= h.len() {
        return None;
    }
    h[de..].windows(agulha.len()).position(|w| w == agulha).map(|p| p + de)
}

/// Lê um valor do bloco de versão: a chave em UTF-16, `\0`, alinhamento de
/// 4 bytes e o valor em UTF-16 até `\0`.
fn valor(bloco: &[u8], chave: &str) -> Option<String> {
    let mut k = utf16(chave);
    k.extend_from_slice(&[0, 0]);
    let mut i = achar(bloco, &k, 0)? + k.len();
    while i % 4 != 0 {
        i += 1;
    }
    // valores vazios deixam só zeros até a próxima entrada
    let mut un = Vec::new();
    while i + 1 < bloco.len() && un.len() < 256 {
        let c = u16::from_le_bytes([bloco[i], bloco[i + 1]]);
        if c == 0 {
            break;
        }
        un.push(c);
        i += 2;
    }
    let s = String::from_utf16_lossy(&un).trim().to_string();
    (!s.is_empty() && s.chars().all(|c| !c.is_control())).then_some(s)
}

/// Procura o primeiro `VS_VERSION_INFO` do arquivo (o do instalador de fora,
/// não o dos programas que ele carrega dentro) e tira empresa, produto e versão.
pub fn info_versao(caminho: &Path) -> Result<InfoVersao> {
    const PEDACO: usize = 8 << 20;
    const SOBRA: usize = 64 << 10;
    let marca = utf16("VS_VERSION_INFO");
    let mut f = std::fs::File::open(caminho)?;
    let mut buf: Vec<u8> = Vec::with_capacity(PEDACO + SOBRA);
    let mut lido = vec![0u8; PEDACO];
    // `base` (posição de buf[0] no arquivo) fica sempre múltipla de 4,
    // para o alinhamento do recurso de versão bater.
    loop {
        let n = f.read(&mut lido)?;
        buf.extend_from_slice(&lido[..n]);
        if let Some(p) = achar(&buf, &marca, 0) {
            if buf.len() - p < 4096 && n > 0 {
                continue; // o bloco ainda não chegou inteiro
            }
            let fim = (p + 8192).min(buf.len());
            let ini = p - p % 4;
            let bloco = &buf[ini..fim];
            return Ok(InfoVersao {
                empresa: valor(bloco, "CompanyName"),
                produto: valor(bloco, "ProductName"),
                descricao: valor(bloco, "FileDescription"),
                versao: valor(bloco, "ProductVersion").or_else(|| valor(bloco, "FileVersion")),
            });
        }
        if n == 0 {
            return Ok(InfoVersao::default());
        }
        if buf.len() > SOBRA {
            let corte = (buf.len() - SOBRA) / 4 * 4;
            buf.drain(..corte);
        }
    }
}

/// Dados que vêm do painel; o que faltar sai do próprio arquivo.
#[derive(Debug, Default)]
pub struct Formulario {
    pub fabricante: Option<String>,
    pub nome: Option<String>,
    pub versao: Option<String>,
    pub descricao: Option<String>,
}

fn limpo(s: &Option<String>) -> Option<String> {
    s.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(String::from)
}

fn sha256(caminho: &Path) -> Result<(String, u64)> {
    let mut f = std::fs::File::open(caminho)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut total = 0u64;
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        total += n as u64;
        h.update(&buf[..n]);
    }
    Ok((hex::encode(h.finalize()), total))
}

/// Guarda o arquivo como aplicativo da marca. O arquivo de origem é movido.
pub fn registrar(amb: &Ambiente, conn: &Connection, origem: &Path, form: &Formulario) -> Result<Aplicativo> {
    let arquivo = origem.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let info = info_versao(origem).unwrap_or_default();
    let fab_bruto = limpo(&form.fabricante)
        .or_else(|| info.empresa.clone())
        .with_context(|| format!("{arquivo}: informe a marca (o arquivo não diz quem é o fabricante)"))?;
    let canon = normalizar_fabricante(&fab_bruto);
    if canon.is_empty() {
        bail!("{arquivo}: marca inválida");
    }
    // "Seiko Epson Corporation" aparece como "EPSON", igual aos drivers.
    let fabricante = if limpo(&form.fabricante).is_some() {
        db::nome_fabricante(conn, &canon)?.filter(|n| normalizar_fabricante(n) == canon).unwrap_or(fab_bruto)
    } else {
        // sem driver dessa marca ainda: "EPSON" em vez de "Seiko Epson Corporation"
        db::nome_fabricante(conn, &canon)?.unwrap_or_else(|| canon.to_uppercase())
    };
    let nome = limpo(&form.nome)
        .or_else(|| info.produto.clone())
        .or_else(|| info.descricao.clone())
        .unwrap_or_else(|| {
            Path::new(&arquivo).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or(arquivo.clone())
        });
    let (sha, tamanho) = sha256(origem)?;
    let destino = amb.dirs.blob(&sha);
    if !destino.exists() {
        std::fs::create_dir_all(destino.parent().unwrap())?;
        if std::fs::rename(origem, &destino).is_err() {
            std::fs::copy(origem, &destino)?;
            let _ = std::fs::remove_file(origem);
        }
    } else {
        let _ = std::fs::remove_file(origem);
    }
    let a = Aplicativo {
        sha256: sha,
        fabricante,
        fabricante_canon: canon,
        nome,
        versao: limpo(&form.versao).or(info.versao),
        descricao: limpo(&form.descricao),
        arquivo,
        tamanho,
        criado_em: db::agora(),
    };
    db::salvar_aplicativo(conn, &a)?;
    Ok(a)
}

#[cfg(test)]
mod testes {
    use super::*;

    /// Monta um bloco de versão como o compilador de recursos faz.
    fn entrada(chave: &str, val: &str) -> Vec<u8> {
        let mut v = vec![0u8; 6]; // wLength, wValueLength, wType
        v.extend(utf16(chave));
        v.extend([0, 0]);
        while v.len() % 4 != 0 {
            v.push(0);
        }
        v.extend(utf16(val));
        v.extend([0, 0]);
        while v.len() % 4 != 0 {
            v.push(0);
        }
        v
    }

    #[test]
    fn le_recurso_de_versao() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("EpsonNet.exe");
        let mut d = b"MZ".to_vec();
        d.resize(1000, 0x90);
        d.extend(vec![0u8; 6]);
        d.extend(utf16("VS_VERSION_INFO"));
        d.extend([0, 0]);
        d.resize((d.len() + 3) / 4 * 4 + 52, 0);
        d.extend(entrada("CompanyName", "Seiko Epson Corporation"));
        d.extend(entrada("FileDescription", "EpsonNet Config"));
        d.extend(entrada("ProductName", ""));
        d.extend(entrada("ProductVersion", "4.9.6"));
        d.resize(d.len() + 5000, 0);
        std::fs::write(&p, &d).unwrap();
        let i = info_versao(&p).unwrap();
        assert_eq!(i.empresa.as_deref(), Some("Seiko Epson Corporation"));
        assert_eq!(i.descricao.as_deref(), Some("EpsonNet Config"));
        assert_eq!(i.produto, None);
        assert_eq!(i.versao.as_deref(), Some("4.9.6"));
    }

    #[test]
    fn sem_recurso_de_versao() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("x.bin");
        std::fs::write(&p, vec![7u8; 100_000]).unwrap();
        assert_eq!(info_versao(&p).unwrap(), InfoVersao::default());
    }
}
