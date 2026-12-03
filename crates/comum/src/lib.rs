//! Tipos e regras compartilhados entre o servidor MyDriver e o app cliente.
//!
//! Tudo que os dois lados precisam calcular igual (chave de Hardware ID,
//! nome normalizado de modelo, ID de pacote) mora aqui, para o cliente
//! conseguir conferir o que o servidor mandou.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

// ---------------------------------------------------------------- arquitetura

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Arch {
    X86,
    Amd64,
    Arm64,
    Ia64,
}

impl Arch {
    pub fn como_str(self) -> &'static str {
        match self {
            Arch::X86 => "x86",
            Arch::Amd64 => "amd64",
            Arch::Arm64 => "arm64",
            Arch::Ia64 => "ia64",
        }
    }

    pub fn de_str(s: &str) -> Option<Arch> {
        match s.trim().to_ascii_lowercase().as_str() {
            "x86" | "i386" | "i686" | "win32" => Some(Arch::X86),
            "amd64" | "x64" | "x86_64" => Some(Arch::Amd64),
            "arm64" | "aarch64" => Some(Arch::Arm64),
            "ia64" => Some(Arch::Ia64),
            _ => None,
        }
    }

    /// Converte a decoração de uma seção de modelos do INF
    /// (`NTamd64`, `NTamd64.10.0...`, `NTx86`, `NT`, vazio) na arquitetura.
    /// Sem plataforma explícita o Windows só usa a seção em x86.
    pub fn de_decoracao(dec: &str) -> Option<Arch> {
        let d = dec.trim().to_ascii_lowercase();
        let plataforma = d.split('.').next().unwrap_or("");
        match plataforma {
            "" | "nt" | "ntx86" => Some(Arch::X86),
            "ntamd64" => Some(Arch::Amd64),
            "ntarm64" => Some(Arch::Arm64),
            "ntia64" => Some(Arch::Ia64),
            _ => None,
        }
    }
}

// ---------------------------------------------------------------- assinatura

/// O que o servidor conseguiu ler do catálogo `.cat` do pacote.
/// A validação definitiva (cadeia de certificados) é feita no Windows
/// pelo cliente, com `WinVerifyTrust`, antes de instalar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Assinatura {
    /// Assinado pelo programa de compatibilidade de hardware da Microsoft.
    Whql,
    /// Assinado pelo próprio fabricante (ou outro editor).
    Fabricante,
    /// Existe catálogo mas não foi possível lê-lo.
    Ilegivel,
    /// O pacote não traz catálogo.
    Ausente,
}

impl Assinatura {
    pub fn como_str(self) -> &'static str {
        match self {
            Assinatura::Whql => "whql",
            Assinatura::Fabricante => "fabricante",
            Assinatura::Ilegivel => "ilegivel",
            Assinatura::Ausente => "ausente",
        }
    }

    pub fn de_str(s: &str) -> Assinatura {
        match s {
            "whql" => Assinatura::Whql,
            "fabricante" => Assinatura::Fabricante,
            "ilegivel" => Assinatura::Ilegivel,
            _ => Assinatura::Ausente,
        }
    }
}

// ---------------------------------------------------------------- API: busca

/// O que o app cliente sabe sobre a impressora detectada.
/// Basta preencher o que tiver: Hardware IDs (USB), Device ID 1284,
/// ou fabricante + modelo (mDNS/SNMP).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PedidoBusca {
    #[serde(default)]
    pub hardware_ids: Vec<String>,
    #[serde(default)]
    pub compatible_ids: Vec<String>,
    #[serde(default)]
    pub device_id_1284: Option<String>,
    #[serde(default)]
    pub fabricante: Option<String>,
    #[serde(default)]
    pub modelo: Option<String>,
    /// Arquitetura do Windows do cliente. Sem ela, volta tudo.
    #[serde(default)]
    pub arch: Option<Arch>,
    #[serde(default)]
    pub limite: Option<usize>,
}

/// Por que um driver foi sugerido (do mais forte para o mais fraco).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Motivo {
    HardwareId,
    HardwareIdDerivado,
    NomeExato,
    CompatibleId,
    NomeParecido,
    Universal,
}

impl Motivo {
    pub fn pontos(self) -> u32 {
        match self {
            Motivo::HardwareId => 100,
            Motivo::HardwareIdDerivado => 90,
            Motivo::NomeExato => 70,
            Motivo::CompatibleId => 50,
            Motivo::NomeParecido => 40,
            Motivo::Universal => 30,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Candidato {
    pub pacote_id: String,
    pub modelo: String,
    pub fabricante: String,
    pub arch: Arch,
    pub classe: Option<String>,
    pub versao: Option<String>,
    pub data: Option<String>,
    pub assinatura: Assinatura,
    pub assinante: Option<String>,
    pub completo: bool,
    pub motivo: Motivo,
    pub pontuacao: u32,
    /// INF a usar (relativo à raiz do pacote) e seção de instalação.
    pub inf: String,
    pub secao_instalacao: String,
    /// Hardware ID do driver que casou, quando o motivo é um ID.
    pub hardware_id: Option<String>,
    pub tamanho: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RespostaBusca {
    pub candidatos: Vec<Candidato>,
    pub fabricante_detectado: Option<String>,
    pub modelo_detectado: Option<String>,
}

// ---------------------------------------------------------------- API: pacotes

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArquivoPacote {
    /// Caminho relativo à raiz do pacote, com `/`.
    pub caminho: String,
    pub sha256: String,
    pub tamanho: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModeloPacote {
    pub nome: String,
    pub fabricante: String,
    pub arch: Arch,
    pub secao: String,
    pub inf: String,
    pub hardware_ids: Vec<String>,
    pub compatible_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManifestoPacote {
    pub id: String,
    pub fabricante: String,
    pub provedor: Option<String>,
    pub classe: Option<String>,
    pub versao: Option<String>,
    pub data: Option<String>,
    pub assinatura: Assinatura,
    pub assinante: Option<String>,
    pub completo: bool,
    pub faltando: u32,
    pub modo: String,
    pub tamanho: u64,
    pub infs: Vec<String>,
    pub modelos: Vec<ModeloPacote>,
    pub arquivos: Vec<ArquivoPacote>,
}

/// Aplicativo da marca (utilitário de scanner, configuração de rede...),
/// guardado inteiro como o fabricante distribui.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Aplicativo {
    pub sha256: String,
    pub fabricante: String,
    pub fabricante_canon: String,
    pub nome: String,
    pub versao: Option<String>,
    pub descricao: Option<String>,
    /// Nome do arquivo original (ex.: EpsonNetConfig.exe).
    pub arquivo: String,
    pub tamanho: u64,
    pub criado_em: String,
}

/// ID do pacote: SHA-256 da lista ordenada `caminho\tsha256\n`.
/// Dois pacotes com o mesmo conteúdo têm o mesmo ID, em qualquer pasta.
pub fn id_pacote(arquivos: &[ArquivoPacote]) -> String {
    let mut ordenados: Vec<&ArquivoPacote> = arquivos.iter().collect();
    ordenados.sort_by_key(|a| a.caminho.to_lowercase());
    let mut h = Sha256::new();
    for a in ordenados {
        h.update(a.caminho.to_lowercase().as_bytes());
        h.update(b"\t");
        h.update(a.sha256.as_bytes());
        h.update(b"\n");
    }
    hex::encode(h.finalize())
}

// ---------------------------------------------------------------- normalização

/// Chave de comparação de um Hardware ID: sem o prefixo do barramento
/// (`USBPRINT\`, `WSDPRINT\`, `LPTENUM\`...), em maiúsculas. Assim a mesma
/// impressora casa, ligada por USB ou pela rede.
pub fn chave_hwid(id: &str) -> String {
    let t = id.trim();
    let parte = t.rsplit('\\').next().unwrap_or(t);
    parte.to_ascii_uppercase()
}

/// Remove os 4 dígitos hexa finais (checksum que o Windows põe nos IDs
/// gerados a partir do Device ID 1284), se houver.
pub fn sem_crc(chave: &str) -> &str {
    let b = chave.as_bytes();
    if b.len() > 8 && b[b.len() - 4..].iter().all(|c| c.is_ascii_hexdigit()) {
        &chave[..chave.len() - 4]
    } else {
        chave
    }
}

/// Grupos de dígitos, na ordem: "M404dn 2" -> ["404", "2"].
pub fn grupos_digitos(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut atual = String::new();
    for c in s.chars() {
        if c.is_ascii_digit() {
            atual.push(c);
        } else if !atual.is_empty() {
            out.push(std::mem::take(&mut atual));
        }
    }
    if !atual.is_empty() {
        out.push(atual);
    }
    out
}

const FABRICANTES: &[(&str, &str)] = &[
    ("hewlettpackard", "hp"),
    ("hpinc", "hp"),
    ("hp", "hp"),
    ("seikoepson", "epson"),
    ("epson", "epson"),
    ("canon", "canon"),
    ("brother", "brother"),
    ("samsung", "samsung"),
    ("fujixerox", "fujifilm"),
    ("fujifilm", "fujifilm"),
    ("xerox", "xerox"),
    ("kyocera", "kyocera"),
    ("ricoh", "ricoh"),
    ("lexmark", "lexmark"),
    ("okidata", "oki"),
    ("oki", "oki"),
    ("konicaminolta", "konicaminolta"),
    ("minolta", "konicaminolta"),
    ("sharp", "sharp"),
    ("toshiba", "toshiba"),
    ("dell", "dell"),
    ("lenovo", "lenovo"),
    ("pantum", "pantum"),
    ("zebra", "zebra"),
    ("elgin", "elgin"),
    ("bematech", "bematech"),
    ("olivetti", "olivetti"),
    ("panasonic", "panasonic"),
    ("sindoh", "sindoh"),
    ("generic", "generic"),
    ("generico", "generic"),
    ("genérico", "generic"),
    ("microsoft", "microsoft"),
    // nomes diferentes da mesma marca nos .inf
    ("eastmankodak", "kodak"),
    ("kodak", "kodak"),
    ("compaq", "compaq"),
    ("outputtech", "outputtech"),
    ("utax", "utax"),
    ("infoprint", "infoprint"),
    ("azurewa", "azurewave"),
    ("zdesigner", "zebra"),
    ("umax", "umax"),
];

/// Muda sempre que a tabela acima muda: o servidor recalcula as marcas já
/// guardadas quando encontra um valor diferente no banco.
pub const VERSAO_FABRICANTES: u32 = 2;

/// Palavras que identificam fabricante dentro do nome do modelo.
const PALAVRAS_FABRICANTE: &[&str] = &[
    "hp", "hewlett", "packard", "hewlettpackard", "epson", "seiko", "canon", "brother",
    "samsung", "xerox", "fuji", "fujifilm", "kyocera", "mita", "ricoh", "lexmark", "oki",
    "okidata", "konica", "minolta", "sharp", "toshiba", "dell", "lenovo", "pantum", "zebra",
    "elgin", "bematech", "olivetti", "panasonic", "sindoh",
];

/// Palavras que não ajudam a identificar o modelo.
const PALAVRAS_VAZIAS: &[&str] = &[
    "series", "serie", "printer", "printers", "driver", "class", "the", "inc", "corp",
    "corporation", "co", "ltd", "impressora", "v3", "v4", "pcl", "pcl3", "pcl3gui", "pcl5",
    "pcl5e", "pcl5c", "pcl6", "pclxl", "ps", "ps3", "postscript", "xps", "ufr", "ufrii", "ufr2",
    "lips", "gdi", "kx",
];

/// Nome canônico do fabricante: "Hewlett-Packard" e "HP Inc." viram "hp".
pub fn normalizar_fabricante(s: &str) -> String {
    let compacto: String = s
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect();
    for (prefixo, canon) in FABRICANTES {
        if compacto.starts_with(prefixo) {
            return (*canon).to_string();
        }
    }
    compacto
}

fn tokens(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(|t| t.to_lowercase())
        .collect()
}

/// Nome do modelo compactado para comparação, sem fabricante, sem
/// "series"/"PCL 6"/etc: "HP LaserJet Pro M404 PCL 6" -> "laserjetprom404".
pub fn nome_compacto(nome: &str) -> String {
    let toks = tokens(nome);
    let mut out = String::new();
    let mut i = 0;
    while i < toks.len() {
        let t = toks[i].as_str();
        i += 1;
        let eh_pdl = matches!(t, "pcl" | "ufr" | "ps" | "lips");
        if PALAVRAS_FABRICANTE.contains(&t) || PALAVRAS_VAZIAS.contains(&t) {
            // "PCL 6", "UFR II", "PS 3": engole o complemento
            if eh_pdl {
                if let Some(prox) = toks.get(i) {
                    if matches!(prox.as_str(), "3" | "5" | "5e" | "5c" | "6" | "xl" | "ii" | "2") {
                        i += 1;
                    }
                }
            }
            continue;
        }
        out.push_str(t);
    }
    out
}

/// Driver "universal"/genérico do fabricante (HP UPD, Canon Generic...).
pub fn eh_universal(nome: &str) -> bool {
    let n = nome.to_lowercase();
    n.contains("universal")
        || n.contains("generic")
        || n.contains("genérico")
        || n.contains("global print")
        || n.contains("class driver")
        || tokens(&n).iter().any(|t| t == "upd")
}

// ---------------------------------------------------------------- IEEE 1284

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceId1284 {
    pub fabricante: Option<String>,
    pub modelo: Option<String>,
    pub comandos: Vec<String>,
    pub cid: Option<String>,
}

impl DeviceId1284 {
    /// "MFG:HP;MDL:DeskJet 2700 series;CMD:PCL3GUI,PJL;CID:HPDJ;"
    pub fn parse(s: &str) -> DeviceId1284 {
        let mut d = DeviceId1284::default();
        for parte in s.split(';') {
            let Some((k, v)) = parte.split_once(':') else { continue };
            let k: String = k
                .chars()
                .filter(|c| c.is_ascii_graphic() || *c == ' ')
                .collect::<String>()
                .trim()
                .to_ascii_uppercase();
            let v = v.trim();
            if v.is_empty() {
                continue;
            }
            match k.as_str() {
                "MFG" | "MANUFACTURER" => d.fabricante = Some(v.to_string()),
                "MDL" | "MODEL" => d.modelo = Some(v.to_string()),
                "CMD" | "COMMAND SET" => {
                    d.comandos = v.split(',').map(|c| c.trim().to_string()).filter(|c| !c.is_empty()).collect()
                }
                "CID" | "COMPATIBLE ID" => d.cid = Some(v.to_string()),
                _ => {}
            }
        }
        d
    }

    /// Início do Hardware ID que o Windows gera: MFG+MDL, espaços viram `_`.
    /// O Windows ainda trunca e acrescenta um checksum; a busca compara
    /// por prefixo.
    pub fn prefixo_hwid(&self) -> Option<String> {
        let f = self.fabricante.as_deref()?;
        let m = self.modelo.as_deref()?;
        let s: String = format!("{f}{m}")
            .chars()
            .map(|c| if c == ' ' { '_' } else { c.to_ascii_uppercase() })
            .collect();
        Some(s)
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn marcas_com_varios_nomes() {
        for n in ["Eastman Kodak Company", "KODAK", "Kodak Alaris Inc."] {
            assert_eq!(normalizar_fabricante(n), "kodak", "{n}");
        }
        assert_eq!(normalizar_fabricante("Compaq Computer Corp"), "compaq");
        assert_eq!(normalizar_fabricante("OUTPUT_TECH."), "outputtech");
        assert_eq!(normalizar_fabricante("UTAX_TA"), "utax");
        assert_eq!(normalizar_fabricante("ZDesigner"), "zebra");
        assert_eq!(normalizar_fabricante("Genérico"), "generic");
        assert_eq!(normalizar_fabricante("SEIKO EPSON CORPORATION"), "epson");
        assert_eq!(normalizar_fabricante("Seiko"), "seiko");
    }

    #[test]
    fn chave_ignora_barramento() {
        assert_eq!(chave_hwid("USBPRINT\\HPDeskJet_27009F3C"), "HPDESKJET_27009F3C");
        assert_eq!(chave_hwid("WSDPRINT\\HPDeskJet_27009F3C"), "HPDESKJET_27009F3C");
        assert_eq!(chave_hwid("1284_CID_HP_PCL6"), "1284_CID_HP_PCL6");
    }

    #[test]
    fn crc() {
        assert_eq!(sem_crc("HPDESKJET_27009F3C"), "HPDESKJET_2700");
        assert_eq!(sem_crc("1284_CID_HP_PCL6"), "1284_CID_HP_PCL6");
    }

    #[test]
    fn fabricantes() {
        assert_eq!(normalizar_fabricante("Hewlett-Packard"), "hp");
        assert_eq!(normalizar_fabricante("HP Inc."), "hp");
        assert_eq!(normalizar_fabricante("SEIKO EPSON Corp."), "epson");
        assert_eq!(normalizar_fabricante("Kyocera Mita"), "kyocera");
        assert_eq!(normalizar_fabricante("Acme"), "acme");
    }

    #[test]
    fn nomes() {
        assert_eq!(nome_compacto("HP LaserJet Pro M404 PCL 6"), "laserjetprom404");
        assert_eq!(nome_compacto("HP DeskJet 2700 series"), "deskjet2700");
        assert_eq!(nome_compacto("Canon iR-ADV C3525 UFR II"), "iradvc3525");
        assert_eq!(nome_compacto("EPSON L3150 Series"), "l3150");
        assert!(eh_universal("HP Universal Printing PCL 6"));
        assert!(!eh_universal("HP DeskJet 2700"));
    }

    #[test]
    fn device_id() {
        let d = DeviceId1284::parse("MFG:HP;MDL:DeskJet 2700 series;CMD:PCL3GUI,PJL;CID:HPDJ;");
        assert_eq!(d.fabricante.as_deref(), Some("HP"));
        assert_eq!(d.modelo.as_deref(), Some("DeskJet 2700 series"));
        assert_eq!(d.comandos, vec!["PCL3GUI", "PJL"]);
        assert_eq!(d.prefixo_hwid().unwrap(), "HPDESKJET_2700_SERIES");
    }

    #[test]
    fn arch_decoracao() {
        assert_eq!(Arch::de_decoracao("NTamd64.10.0...19041"), Some(Arch::Amd64));
        assert_eq!(Arch::de_decoracao("NTx86"), Some(Arch::X86));
        assert_eq!(Arch::de_decoracao(""), Some(Arch::X86));
        assert_eq!(Arch::de_decoracao("NTarm"), None);
    }

    #[test]
    fn id_independe_da_ordem() {
        let a = ArquivoPacote { caminho: "a.inf".into(), sha256: "1".into(), tamanho: 1 };
        let b = ArquivoPacote { caminho: "B.dll".into(), sha256: "2".into(), tamanho: 1 };
        assert_eq!(id_pacote(&[a.clone(), b.clone()]), id_pacote(&[b, a]));
    }
}
