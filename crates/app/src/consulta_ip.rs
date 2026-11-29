//! Consulta uma impressora pelo IP (quando ela não se anuncia na rede):
//! pergunta o modelo por IPP e, se não der, por SNMP.

use crate::detectar::{Impressora, Origem};
use mydriver_comum::DeviceId1284;
use std::io::Read;
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs, UdpSocket};
use std::time::Duration;

/// O que a impressora disse de si.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Resposta {
    pub device_id: Option<String>,
    pub modelo: Option<String>,
    pub nome: Option<String>,
    pub ipp: bool,
}

/// Aceita "192.168.0.50", "192.168.0.50:631" ou um nome de host.
pub fn endereco(texto: &str) -> Result<IpAddr, String> {
    let t = texto.trim().trim_start_matches("http://").trim_start_matches("ipp://").trim_end_matches('/');
    let host = t.split('/').next().unwrap_or("");
    let host = host.rsplit_once(':').filter(|(_, p)| p.parse::<u16>().is_ok()).map(|(h, _)| h).unwrap_or(host);
    if host.is_empty() {
        return Err("digite o IP da impressora".into());
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(ip);
    }
    (host, 0)
        .to_socket_addrs()
        .ok()
        .and_then(|mut a| a.next())
        .map(|a| a.ip())
        .ok_or_else(|| format!("não achei o endereço {host}"))
}

fn porta_aberta(ip: IpAddr, porta: u16) -> bool {
    TcpStream::connect_timeout(&SocketAddr::new(ip, porta), Duration::from_millis(1500)).is_ok()
}

/// Pergunta à impressora quem ela é e monta a entrada da lista.
pub fn consultar(texto: &str) -> Result<Impressora, String> {
    let ip = endereco(texto)?;
    let mut r = ipp(ip).unwrap_or_default();
    if r.device_id.is_none() && r.modelo.is_none() {
        if let Some(s) = snmp(ip) {
            r = Resposta { ipp: r.ipp, ..s };
        }
    }
    let alcancavel = r.ipp || porta_aberta(ip, 9100) || porta_aberta(ip, 515) || porta_aberta(ip, 80);
    if r.device_id.is_none() && r.modelo.is_none() && !alcancavel {
        return Err(format!("nada respondeu em {ip}. Confira o IP e se o computador está na mesma rede da impressora"));
    }
    let d = r.device_id.as_deref().map(DeviceId1284::parse).unwrap_or_default();
    let modelo = d.modelo.clone().or_else(|| r.modelo.clone());
    let fabricante = d
        .fabricante
        .clone()
        .or_else(|| modelo.as_deref().and_then(|m| m.split_whitespace().next()).map(String::from));
    let nome = r
        .modelo
        .clone()
        .or_else(|| match (&d.fabricante, &d.modelo) {
            (Some(f), Some(m)) if !m.to_lowercase().starts_with(&f.to_lowercase()) => Some(format!("{f} {m}")),
            (_, Some(m)) => Some(m.clone()),
            _ => None,
        })
        .unwrap_or_else(|| format!("Impressora em {ip}"));
    Ok(Impressora {
        nome,
        origem: Origem::Rede,
        hardware_ids: vec![],
        compatible_ids: vec![],
        device_id: r.device_id,
        fabricante,
        modelo,
        ip: Some(ip.to_string()),
        sem_driver: false,
        ipp: r.ipp,
    })
}

// ------------------------------------------------------------------ IPP

fn atributo(buf: &mut Vec<u8>, tag: u8, nome: &str, valor: &str) {
    buf.push(tag);
    buf.extend((nome.len() as u16).to_be_bytes());
    buf.extend(nome.as_bytes());
    buf.extend((valor.len() as u16).to_be_bytes());
    buf.extend(valor.as_bytes());
}

/// Pedido IPP Get-Printer-Attributes só com o que interessa.
pub fn pedido_ipp(uri: &str) -> Vec<u8> {
    let mut b = vec![0x01, 0x01, 0x00, 0x0B, 0, 0, 0, 1, 0x01];
    atributo(&mut b, 0x47, "attributes-charset", "utf-8");
    atributo(&mut b, 0x48, "attributes-natural-language", "en");
    atributo(&mut b, 0x45, "printer-uri", uri);
    atributo(&mut b, 0x44, "requested-attributes", "printer-device-id");
    for v in ["printer-make-and-model", "printer-info", "printer-name"] {
        atributo(&mut b, 0x44, "", v);
    }
    b.push(0x03);
    b
}

/// Lê os atributos de texto da resposta IPP (primeiro valor de cada um).
pub fn ler_ipp(r: &[u8]) -> Option<Vec<(String, String)>> {
    if r.len() < 8 || r[2] != 0 || r[3] > 0x07 {
        return None; // status diferente de "successful-ok*"
    }
    let mut i = 8;
    let mut out: Vec<(String, String)> = vec![];
    while i < r.len() {
        let tag = r[i];
        i += 1;
        if tag == 0x03 {
            break;
        }
        if tag < 0x10 {
            continue; // início de grupo
        }
        let n = u16::from_be_bytes([*r.get(i)?, *r.get(i + 1)?]) as usize;
        let nome = String::from_utf8_lossy(r.get(i + 2..i + 2 + n)?).to_string();
        i += 2 + n;
        let v = u16::from_be_bytes([*r.get(i)?, *r.get(i + 1)?]) as usize;
        let valor = r.get(i + 2..i + 2 + v)?;
        i += 2 + v;
        // texto/nome/keyword/uri (0x41..0x49)
        if !nome.is_empty() && (0x41..=0x49).contains(&tag) {
            let s = String::from_utf8_lossy(valor).trim().to_string();
            if !s.is_empty() && !out.iter().any(|(k, _)| *k == nome) {
                out.push((nome, s));
            }
        }
    }
    Some(out)
}

fn ipp(ip: IpAddr) -> Option<Resposta> {
    let host = match ip {
        IpAddr::V6(v6) => format!("[{v6}]"),
        v4 => v4.to_string(),
    };
    let agente: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(4)))
        .http_status_as_error(false)
        .build()
        .into();
    for caminho in ["/ipp/print", "/ipp", "/ipp/printer", "/"] {
        let uri = format!("ipp://{host}:631{caminho}");
        let Ok(mut resp) = agente
            .post(format!("http://{host}:631{caminho}"))
            .header("Content-Type", "application/ipp")
            .send(&pedido_ipp(&uri)[..])
        else {
            return None; // porta 631 fechada: nem tenta os outros caminhos
        };
        if resp.status() != 200 {
            continue;
        }
        let mut corpo = vec![];
        if resp.body_mut().as_reader().take(1 << 20).read_to_end(&mut corpo).is_err() {
            continue;
        }
        let Some(attrs) = ler_ipp(&corpo) else { continue };
        let pega = |k: &str| attrs.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
        return Some(Resposta {
            device_id: pega("printer-device-id").filter(|d| d.contains(':')),
            modelo: pega("printer-make-and-model"),
            nome: pega("printer-info").or_else(|| pega("printer-name")),
            ipp: true,
        });
    }
    Some(Resposta { ipp: true, ..Default::default() })
}

// ------------------------------------------------------------------ SNMP v1

fn tlv(tag: u8, conteudo: &[u8]) -> Vec<u8> {
    let mut v = vec![tag];
    let n = conteudo.len();
    if n < 0x80 {
        v.push(n as u8);
    } else if n < 0x100 {
        v.extend([0x81, n as u8]);
    } else {
        v.extend([0x82, (n >> 8) as u8, n as u8]);
    }
    v.extend(conteudo);
    v
}

fn oid(s: &str) -> Vec<u8> {
    let p: Vec<u32> = s.split('.').filter_map(|x| x.parse().ok()).collect();
    let mut v = vec![(p[0] * 40 + p[1]) as u8];
    for &n in &p[2..] {
        let mut grupos = vec![(n & 0x7f) as u8];
        let mut m = n >> 7;
        while m > 0 {
            grupos.push(((m & 0x7f) as u8) | 0x80);
            m >>= 7;
        }
        v.extend(grupos.into_iter().rev());
    }
    v
}

pub fn pedido_snmp(o: &str, id: u8) -> Vec<u8> {
    let varbind = tlv(0x30, &[tlv(0x06, &oid(o)), vec![0x05, 0x00]].concat());
    let pdu = tlv(
        0xA0,
        &[tlv(0x02, &[id]), tlv(0x02, &[0]), tlv(0x02, &[0]), tlv(0x30, &varbind)].concat(),
    );
    tlv(0x30, &[tlv(0x02, &[0]), tlv(0x04, b"public"), pdu].concat())
}

/// (tag, conteúdo, resto)
fn ler_tlv(b: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let tag = *b.first()?;
    let l0 = *b.get(1)? as usize;
    let (n, ini) = if l0 < 0x80 {
        (l0, 2)
    } else {
        let k = l0 & 0x7f;
        if k == 0 || k > 3 {
            return None;
        }
        let mut n = 0usize;
        for j in 0..k {
            n = (n << 8) | *b.get(2 + j)? as usize;
        }
        (n, 2 + k)
    };
    Some((tag, b.get(ini..ini + n)?, b.get(ini + n..)?))
}

/// Valor (texto) da resposta SNMP GET, se veio sem erro.
pub fn ler_snmp(b: &[u8]) -> Option<String> {
    let (_, msg, _) = ler_tlv(b)?;
    let (_, _, r) = ler_tlv(msg)?; // versão
    let (_, _, r) = ler_tlv(r)?; // comunidade
    let (t, pdu, _) = ler_tlv(r)?;
    if t != 0xA2 {
        return None;
    }
    let (_, _, r) = ler_tlv(pdu)?; // request-id
    let (_, erro, r) = ler_tlv(r)?;
    if erro.iter().any(|&x| x != 0) {
        return None;
    }
    let (_, _, r) = ler_tlv(r)?; // error-index
    let (_, binds, _) = ler_tlv(r)?;
    let (_, bind, _) = ler_tlv(binds)?;
    let (_, _, r) = ler_tlv(bind)?; // oid
    let (t, v, _) = ler_tlv(r)?;
    if t != 0x04 {
        return None;
    }
    let s = String::from_utf8_lossy(v).trim_matches(|c: char| c == '\0' || c.is_whitespace()).to_string();
    (!s.is_empty()).then_some(s)
}

/// `Err` quando não veio resposta nenhuma (SNMP desligado ou IP errado).
fn snmp_get(sock: &UdpSocket, destino: SocketAddr, o: &str, id: u8) -> Result<Option<String>, ()> {
    let pedido = pedido_snmp(o, id);
    let mut buf = [0u8; 2048];
    for _ in 0..2 {
        sock.send_to(&pedido, destino).map_err(|_| ())?;
        if let Ok((n, _)) = sock.recv_from(&mut buf) {
            return Ok(ler_snmp(&buf[..n]));
        }
    }
    Err(())
}

fn snmp(ip: IpAddr) -> Option<Resposta> {
    let local = if ip.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" };
    let sock = UdpSocket::bind(local).ok()?;
    sock.set_read_timeout(Some(Duration::from_millis(1200))).ok()?;
    let destino = SocketAddr::new(ip, 161);
    // ID 1284 (MIB da PWG), descrição do dispositivo e do sistema
    // sem resposta à primeira pergunta: nem tenta as outras
    let device_id = snmp_get(&sock, destino, "1.3.6.1.4.1.2699.1.2.1.2.1.1.3.1", 1).ok()?.filter(|d| d.contains(':'));
    let descr = snmp_get(&sock, destino, "1.3.6.1.2.1.25.3.2.1.3.1", 2).ok().flatten();
    let sys = if device_id.is_none() && descr.is_none() {
        snmp_get(&sock, destino, "1.3.6.1.2.1.1.1.0", 3).ok().flatten()
    } else {
        None
    };
    if device_id.is_none() && descr.is_none() && sys.is_none() {
        return None;
    }
    Some(Resposta { device_id, modelo: descr.or(sys), nome: None, ipp: false })
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn le_resposta_ipp() {
        let mut r = vec![0x01, 0x01, 0x00, 0x00, 0, 0, 0, 1, 0x01];
        atributo(&mut r, 0x47, "attributes-charset", "utf-8");
        r.push(0x04);
        atributo(&mut r, 0x41, "printer-device-id", "MFG:EPSON;MDL:L4260 Series;CMD:ESCPL2;");
        atributo(&mut r, 0x41, "printer-make-and-model", "EPSON L4260 Series");
        r.push(0x03);
        let a = ler_ipp(&r).unwrap();
        assert!(a.contains(&("printer-make-and-model".into(), "EPSON L4260 Series".into())));
        assert!(a.iter().any(|(k, v)| k == "printer-device-id" && v.starts_with("MFG:EPSON")));
        // status de erro (client-error-not-found)
        let mut e = r.clone();
        e[2] = 0x04;
        assert!(ler_ipp(&e).is_none());
    }

    #[test]
    fn snmp_ida_e_volta() {
        // Monta uma resposta como a impressora mandaria e confere a leitura.
        let o = "1.3.6.1.2.1.25.3.2.1.3.1";
        let varbind = tlv(0x30, &[tlv(0x06, &oid(o)), tlv(0x04, b"Brother HL-L2350DW series")].concat());
        let pdu = tlv(0xA2, &[tlv(0x02, &[2]), tlv(0x02, &[0]), tlv(0x02, &[0]), tlv(0x30, &varbind)].concat());
        let msg = tlv(0x30, &[tlv(0x02, &[0]), tlv(0x04, b"public"), pdu].concat());
        assert_eq!(ler_snmp(&msg).as_deref(), Some("Brother HL-L2350DW series"));
        // pedido: OID 2699 (PWG) usa dois bytes em base 128
        assert_eq!(oid("1.3.6.1.4.1.2699"), vec![0x2b, 6, 1, 4, 1, 0x95, 0x0b]);
        assert_eq!(pedido_snmp(o, 1)[0], 0x30);
    }

    #[test]
    fn aceita_ip_com_porta_ou_prefixo() {
        assert_eq!(endereco("192.168.0.50").unwrap().to_string(), "192.168.0.50");
        assert_eq!(endereco(" http://192.168.0.50:631/ ").unwrap().to_string(), "192.168.0.50");
        assert!(endereco("").is_err());
    }
}

/// Teste manual contra um IP real: MYDRIVER_IP_TESTE=192.168.0.50 cargo test -- --ignored
#[cfg(test)]
#[test]
#[ignore]
fn consulta_ip_real() {
    let ip = std::env::var("MYDRIVER_IP_TESTE").expect("defina MYDRIVER_IP_TESTE");
    let r = consultar(&ip);
    eprintln!("{r:#?}");
    assert!(r.is_ok());
}
