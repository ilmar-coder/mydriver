//! Leitura do catálogo de assinatura (`.cat`) de um pacote de driver.
//!
//! O `.cat` é um PKCS#7 `SignedData`. Aqui só identificamos quem assinou
//! (WHQL da Microsoft ou o fabricante); a validação criptográfica completa
//! da cadeia é feita no Windows pelo cliente, antes de instalar.

use mydriver_comum::Assinatura;

const EDITORES_WHQL: &[&str] = &[
    "Microsoft Windows Hardware Compatibility Publisher",
    "Microsoft Windows Third Party Component Publisher",
    "Microsoft Windows",
];

/// Classifica a assinatura e devolve o nome (CN) de quem assinou.
pub fn analisar(bytes: &[u8]) -> (Assinatura, Option<String>) {
    match assinantes(bytes) {
        Ok(nomes) if !nomes.is_empty() => {
            let whql = nomes.iter().find(|n| EDITORES_WHQL.iter().any(|w| n.starts_with(w)));
            match whql {
                Some(n) => (Assinatura::Whql, Some(n.clone())),
                None => (Assinatura::Fabricante, Some(nomes[0].clone())),
            }
        }
        _ => (Assinatura::Ilegivel, None),
    }
}

fn assinantes(bytes: &[u8]) -> anyhow::Result<Vec<String>> {
    use cms::cert::CertificateChoices;
    use cms::content_info::ContentInfo;
    use cms::signed_data::{SignedData, SignerIdentifier};
    use der::{Decode, Reader, SliceReader};

    let ci = match ContentInfo::from_der(bytes) {
        Ok(ci) => ci,
        Err(_) => {
            // alguns catálogos têm bytes de preenchimento no fim
            let mut r = SliceReader::new(bytes)?;
            let ci = ContentInfo::decode(&mut r)?;
            let _ = r.remaining_len();
            ci
        }
    };
    let sd: SignedData = ci.content.decode_as()?;

    let certs: Vec<&x509_cert::Certificate> = sd
        .certificates
        .iter()
        .flat_map(|s| s.0.iter())
        .filter_map(|c| match c {
            CertificateChoices::Certificate(c) => Some(c),
            _ => None,
        })
        .collect();

    let mut out = Vec::new();
    for si in sd.signer_infos.0.iter() {
        let cert = match &si.sid {
            SignerIdentifier::IssuerAndSerialNumber(isn) => certs.iter().find(|c| {
                c.tbs_certificate.serial_number == isn.serial_number && c.tbs_certificate.issuer == isn.issuer
            }),
            SignerIdentifier::SubjectKeyIdentifier(_) => None,
        };
        if let Some(c) = cert {
            out.push(nome_comum(&c.tbs_certificate.subject.to_string()));
        }
    }
    Ok(out)
}

/// Pega o CN de um nome no formato RFC 4514 ("CN=Fulano,O=Empresa").
fn nome_comum(dn: &str) -> String {
    let mut partes = Vec::new();
    let mut atual = String::new();
    let mut escape = false;
    for c in dn.chars() {
        if escape {
            atual.push(c);
            escape = false;
        } else if c == '\\' {
            escape = true;
        } else if c == ',' || c == '+' {
            partes.push(std::mem::take(&mut atual));
        } else {
            atual.push(c);
        }
    }
    partes.push(atual);
    partes
        .iter()
        .find_map(|p| p.trim().strip_prefix("CN=").map(|s| s.trim().to_string()))
        .unwrap_or_else(|| dn.to_string())
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn le_catalogo_whql() {
        let bytes = include_bytes!("../tests/fixtures/whql.cat");
        let (a, quem) = analisar(bytes);
        assert_eq!(a, Assinatura::Whql);
        assert_eq!(quem.as_deref(), Some("Microsoft Windows Hardware Compatibility Publisher"));
    }

    #[test]
    fn le_catalogo_fabricante() {
        let bytes = include_bytes!("../tests/fixtures/fabricante.cat");
        let (a, quem) = analisar(bytes);
        assert_eq!(a, Assinatura::Fabricante);
        assert_eq!(quem.as_deref(), Some("Fabricante Teste Ltda"));
    }

    #[test]
    fn lixo_e_ilegivel() {
        assert_eq!(analisar(b"nao sou um catalogo").0, Assinatura::Ilegivel);
    }
}
