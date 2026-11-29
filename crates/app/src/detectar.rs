//! Detecta impressoras: USB/PnP no Windows (com Hardware IDs) e, em
//! qualquer sistema, impressoras de rede anunciadas por mDNS/Bonjour.

use mydriver_comum::PedidoBusca;
#[cfg(windows)]
use serde::Deserialize;
use std::collections::HashMap;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)] // Usb só aparece no Windows
pub enum Origem {
    Usb,
    Rede,
}

#[derive(Debug, Clone)]
pub struct Impressora {
    pub nome: String,
    pub origem: Origem,
    pub hardware_ids: Vec<String>,
    pub compatible_ids: Vec<String>,
    pub device_id: Option<String>,
    pub fabricante: Option<String>,
    pub modelo: Option<String>,
    pub ip: Option<String>,
    /// O Windows ainda não tem driver para ela.
    pub sem_driver: bool,
    /// Anuncia impressão IPP (dá para usar sem driver: IPP Everywhere/Mopria).
    pub ipp: bool,
}

impl Impressora {
    pub fn pedido(&self, arch: Option<mydriver_comum::Arch>) -> PedidoBusca {
        PedidoBusca {
            hardware_ids: self.hardware_ids.clone(),
            compatible_ids: self.compatible_ids.clone(),
            device_id_1284: self.device_id.clone(),
            fabricante: self.fabricante.clone(),
            modelo: self.modelo.clone(),
            arch,
            limite: Some(15),
        }
    }
}

pub fn arch_local() -> Option<mydriver_comum::Arch> {
    use mydriver_comum::Arch;
    if !cfg!(windows) {
        return None; // os drivers são para Windows; fora dele mostramos todos
    }
    // Um app x86 rodando num Windows 64 bits precisa do driver de 64 bits.
    match std::env::var("PROCESSOR_ARCHITEW6432").or_else(|_| std::env::var("PROCESSOR_ARCHITECTURE")) {
        Ok(a) if a.eq_ignore_ascii_case("AMD64") => Some(Arch::Amd64),
        Ok(a) if a.eq_ignore_ascii_case("ARM64") => Some(Arch::Arm64),
        Ok(a) if a.eq_ignore_ascii_case("x86") => Some(Arch::X86),
        _ => Some(Arch::Amd64),
    }
}

/// Tudo: USB (Windows) + rede (mDNS). Devolve também avisos.
pub fn detectar() -> (Vec<Impressora>, Vec<String>) {
    let mut avisos = Vec::new();
    let mut lista = Vec::new();
    #[cfg(windows)]
    match windows_pnp() {
        Ok(v) => lista.extend(v),
        Err(e) => avisos.push(format!("USB: {e}")),
    }
    match rede(Duration::from_secs(5)) {
        Ok(v) => lista.extend(v),
        Err(e) => avisos.push(format!("Rede: {e}")),
    }
    (lista, avisos)
}

// ------------------------------------------------------------------ Windows

#[cfg(windows)]
pub fn powershell(script: &str) -> Result<String, String> {
    use std::os::windows::process::CommandExt;
    const SEM_JANELA: u32 = 0x0800_0000;
    let out = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command"])
        .arg(format!("[Console]::OutputEncoding=[Text.Encoding]::UTF8; {script}"))
        .creation_flags(SEM_JANELA)
        .output()
        .map_err(|e| format!("não consegui abrir o PowerShell: {e}"))?;
    let saida = String::from_utf8_lossy(&out.stdout).to_string();
    if out.status.success() {
        Ok(saida)
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        Err(format!("{}{}", saida.trim(), err.trim()))
    }
}

#[cfg(windows)]
#[derive(Deserialize)]
struct Pnp {
    nome: Option<String>,
    #[serde(default)]
    hardware_ids: Option<serde_json::Value>,
    #[serde(default)]
    compatible_ids: Option<serde_json::Value>,
    erro: Option<i64>,
}

#[cfg(windows)]
fn lista_json(v: &Option<serde_json::Value>) -> Vec<String> {
    match v {
        Some(serde_json::Value::Array(a)) => a.iter().filter_map(|x| x.as_str().map(String::from)).collect(),
        Some(serde_json::Value::String(s)) => vec![s.clone()],
        _ => vec![],
    }
}

#[cfg(windows)]
fn windows_pnp() -> Result<Vec<Impressora>, String> {
    let script = r#"$l = @(Get-CimInstance Win32_PnPEntity | Where-Object {
        $_.PNPClass -eq 'Printer' -or (@($_.HardwareID) -match '^(USBPRINT|WSDPRINT|LPTENUM)\\').Count -gt 0 } |
      ForEach-Object { [pscustomobject]@{ nome = $_.Name; hardware_ids = @($_.HardwareID); compatible_ids = @($_.CompatibleID); erro = $_.ConfigManagerErrorCode } })
      ConvertTo-Json -InputObject $l -Depth 3 -Compress"#;
    let saida = powershell(script)?;
    let saida = saida.trim();
    if saida.is_empty() {
        return Ok(vec![]);
    }
    let itens: Vec<Pnp> = serde_json::from_str(saida).map_err(|e| format!("resposta inesperada: {e}"))?;
    Ok(itens
        .into_iter()
        .map(|p| {
            let nome = p.nome.unwrap_or_else(|| "Impressora sem nome".into());
            let hw = lista_json(&p.hardware_ids);
            Impressora {
                fabricante: nome.split_whitespace().next().map(String::from),
                modelo: Some(nome.clone()),
                nome,
                origem: Origem::Usb,
                hardware_ids: hw,
                compatible_ids: lista_json(&p.compatible_ids),
                device_id: None,
                ip: None,
                // 28 = driver não instalado, 1/10/18 = problema de driver
                sem_driver: matches!(p.erro, Some(1 | 10 | 18 | 28)),
                ipp: false,
            }
        })
        .collect())
}

// ------------------------------------------------------------------ rede (mDNS)

const SERVICOS: &[&str] = &["_ipp._tcp.local.", "_ipps._tcp.local.", "_pdl-datastream._tcp.local.", "_printer._tcp.local."];

pub fn rede(tempo: Duration) -> Result<Vec<Impressora>, String> {
    let mdns = mdns_sd::ServiceDaemon::new().map_err(|e| e.to_string())?;
    let mut receptores = Vec::new();
    for s in SERVICOS {
        receptores.push((*s, mdns.browse(s).map_err(|e| e.to_string())?));
    }
    // por host: junta o que cada serviço informou
    let mut achadas: HashMap<String, Impressora> = HashMap::new();
    let fim = Instant::now() + tempo;
    while Instant::now() < fim {
        let mut algo = false;
        for (servico, rx) in &receptores {
            while let Ok(ev) = rx.try_recv() {
                if let mdns_sd::ServiceEvent::ServiceResolved(info) = ev {
                    algo = true;
                    let txt: HashMap<String, String> = info
                        .get_properties()
                        .iter()
                        .map(|p| (p.key().to_ascii_lowercase(), p.val_str().to_string()))
                        .collect();
                    let host = info.get_hostname().to_string();
                    let ip = info.get_addresses().iter().find(|a| a.is_ipv4()).or(info.get_addresses().iter().next()).map(|a| a.to_string());
                    let e = achadas.entry(host.clone()).or_insert_with(|| Impressora {
                        nome: host.trim_end_matches('.').trim_end_matches(".local").to_string(),
                        origem: Origem::Rede,
                        hardware_ids: vec![],
                        compatible_ids: vec![],
                        device_id: None,
                        fabricante: None,
                        modelo: None,
                        ip: None,
                        sem_driver: false,
                        ipp: false,
                    });
                    if e.ip.is_none() {
                        e.ip = ip;
                    }
                    if servico.starts_with("_ipp") {
                        e.ipp = true;
                    }
                    if let Some(ty) = txt.get("ty").filter(|s| !s.is_empty()) {
                        e.nome = ty.clone();
                    }
                    let mfg = txt.get("usb_mfg").filter(|s| !s.is_empty()).cloned();
                    let mdl = txt.get("usb_mdl").filter(|s| !s.is_empty()).cloned();
                    if let (Some(f), Some(m)) = (&mfg, &mdl) {
                        e.device_id = Some(format!("MFG:{f};MDL:{m};"));
                        e.fabricante = Some(f.clone());
                        e.modelo = Some(m.clone());
                    } else if e.modelo.is_none() {
                        let produto = txt.get("product").map(|p| p.trim_matches(['(', ')']).to_string());
                        let nome = txt.get("ty").cloned().or(produto);
                        if let Some(n) = nome.filter(|n| !n.is_empty()) {
                            e.fabricante = n.split_whitespace().next().map(String::from);
                            e.modelo = Some(n);
                        }
                    }
                }
            }
        }
        if !algo {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    let _ = mdns.shutdown();
    let mut v: Vec<Impressora> = achadas.into_values().filter(|i| i.modelo.is_some()).collect();
    v.sort_by(|a, b| a.nome.cmp(&b.nome));
    Ok(v)
}
