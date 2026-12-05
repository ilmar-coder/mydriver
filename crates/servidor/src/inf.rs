//! Leitor de arquivos `.inf` do Windows.
//!
//! Extrai só o que a biblioteca precisa: classe, fabricante, versão,
//! catálogo de assinatura, modelos com Hardware IDs e a lista de arquivos
//! que o driver realmente usa (`[SourceDisksFiles]`). Essa lista é o que
//! permite descartar manuais, utilitários e instaladores na hora de guardar.

use mydriver_comum::Arch;
use std::collections::{HashMap, HashSet};

/// GUIDs de classe aceitos quando o INF não traz `Class=`.
const GUID_PRINTER: &str = "{4d36e979-e325-11ce-bfc1-08002be10318}";
const GUID_IMAGE: &str = "{6bdd1fc6-810f-11d0-bec7-08002be2092f}";

/// Converte os bytes do arquivo em texto (UTF-16 com ou sem BOM, UTF-8,
/// ou Windows-1252 nos INFs antigos).
pub fn decodificar(bytes: &[u8]) -> String {
    use encoding_rs::{UTF_16BE, UTF_16LE, WINDOWS_1252};
    if let Some(resto) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return UTF_16LE.decode_without_bom_handling(resto).0.into_owned();
    }
    if let Some(resto) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        return UTF_16BE.decode_without_bom_handling(resto).0.into_owned();
    }
    if let Some(resto) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(resto).into_owned();
    }
    if bytes.len() >= 4 && bytes[0] != 0 && bytes[1] == 0 && bytes[3] == 0 {
        return UTF_16LE.decode_without_bom_handling(bytes).0.into_owned();
    }
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) => WINDOWS_1252.decode_without_bom_handling(bytes).0.into_owned(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Linha {
    pub chave: Option<String>,
    pub valores: Vec<String>,
}

#[derive(Debug, Default)]
pub struct Inf {
    secoes: Vec<(String, Vec<Linha>)>,
    /// nome da seção em minúsculas -> índices (seções repetidas se somam)
    indice: HashMap<String, Vec<usize>>,
    strings: HashMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModeloInf {
    pub fabricante: String,
    pub nome: String,
    pub secao_instalacao: String,
    pub arch: Arch,
    pub hardware_ids: Vec<String>,
    pub compatible_ids: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct InfoDriver {
    pub classe: Option<String>,
    pub class_guid: Option<String>,
    pub provedor: Option<String>,
    /// Data em ISO (aaaa-mm-dd), vinda de `DriverVer`.
    pub data: Option<String>,
    pub versao: Option<String>,
    pub catalogos: Vec<String>,
    pub modelos: Vec<ModeloInf>,
    /// Arquivos referenciados, relativos à pasta do INF, com `/`.
    pub arquivos: Vec<String>,
    /// O que o Windows precisa para instalar em cada arquitetura dos modelos
    /// (catálogo e arquivos daquela plataforma).
    pub necessarios: Vec<(Arch, Vec<String>)>,
}

impl InfoDriver {
    /// Classe aceita pela configuração (`Printer`, `Image`...).
    pub fn classe_aceita(&self, aceitas: &[String]) -> bool {
        let classe = self.classe.as_deref().map(str::to_ascii_lowercase);
        let guid = self.class_guid.as_deref().map(str::to_ascii_lowercase);
        aceitas.iter().any(|a| {
            let a = a.to_ascii_lowercase();
            if classe.as_deref() == Some(a.as_str()) {
                return true;
            }
            match (a.as_str(), guid.as_deref()) {
                ("printer", Some(GUID_PRINTER)) => true,
                ("image", Some(GUID_IMAGE)) => true,
                _ => false,
            }
        })
    }
}

fn remover_comentario(linha: &str) -> &str {
    let mut aspas = false;
    for (i, c) in linha.char_indices() {
        match c {
            '"' => aspas = !aspas,
            ';' if !aspas => return &linha[..i],
            _ => {}
        }
    }
    linha
}

fn dividir_fora_de_aspas(s: &str, sep: char) -> Vec<&str> {
    let mut partes = Vec::new();
    let mut aspas = false;
    let mut inicio = 0;
    for (i, c) in s.char_indices() {
        if c == '"' {
            aspas = !aspas;
        } else if c == sep && !aspas {
            partes.push(&s[inicio..i]);
            inicio = i + c.len_utf8();
        }
    }
    partes.push(&s[inicio..]);
    partes
}

fn tirar_aspas(s: &str) -> String {
    let t = s.trim();
    if t.len() >= 2 && t.starts_with('"') && t.ends_with('"') {
        t[1..t.len() - 1].replace("\"\"", "\"")
    } else {
        t.to_string()
    }
}

fn parse_linha(linha: &str) -> Linha {
    let mut aspas = false;
    let mut igual = None;
    for (i, c) in linha.char_indices() {
        match c {
            '"' => aspas = !aspas,
            '=' if !aspas => {
                igual = Some(i);
                break;
            }
            _ => {}
        }
    }
    let (chave, resto) = match igual {
        Some(i) => (Some(tirar_aspas(&linha[..i])), &linha[i + 1..]),
        None => (None, linha),
    };
    let valores = dividir_fora_de_aspas(resto, ',').into_iter().map(tirar_aspas).collect();
    Linha { chave, valores }
}

/// Junta partes de caminho de INF (`\x64`, `sub\dir`, `arq.dll`) num caminho
/// relativo com `/`. Recusa `..` para nada escapar da pasta do pacote.
pub fn normalizar_caminho(partes: &[&str]) -> Option<String> {
    let mut comps = Vec::new();
    for p in partes {
        for c in p.split(['\\', '/']) {
            let c = c.trim();
            match c {
                "" | "." => {}
                ".." => return None,
                _ => comps.push(c),
            }
        }
    }
    if comps.is_empty() {
        None
    } else {
        Some(comps.join("/"))
    }
}

fn data_iso(s: &str) -> Option<String> {
    let mut it = s.trim().split(['/', '-']);
    let m: u32 = it.next()?.trim().parse().ok()?;
    let d: u32 = it.next()?.trim().parse().ok()?;
    let a: u32 = it.next()?.trim().parse().ok()?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) || !(1980..=2100).contains(&a) {
        return None;
    }
    Some(format!("{a:04}-{m:02}-{d:02}"))
}

impl Inf {
    pub fn parse(texto: &str) -> Inf {
        let mut inf = Inf::default();
        let mut atual: Option<usize> = None;
        let mut acumulado = String::new();
        for bruta in texto.lines() {
            let t = remover_comentario(bruta).trim_end();
            if let Some(antes) = t.strip_suffix('\\') {
                // continuação de linha
                acumulado.push_str(antes);
                continue;
            }
            acumulado.push_str(t);
            let linha = std::mem::take(&mut acumulado);
            let linha = linha.trim();
            if linha.is_empty() {
                continue;
            }
            if linha.starts_with('[') {
                if let Some(fim) = linha.find(']') {
                    let nome = linha[1..fim].trim().to_string();
                    let idx = inf.secoes.len();
                    inf.indice.entry(nome.to_ascii_lowercase()).or_default().push(idx);
                    inf.secoes.push((nome, Vec::new()));
                    atual = Some(idx);
                }
                continue;
            }
            if let Some(i) = atual {
                inf.secoes[i].1.push(parse_linha(linha));
            }
        }
        inf.carregar_strings();
        inf
    }

    fn carregar_strings(&mut self) {
        let mut nomes: Vec<String> = self
            .indice
            .keys()
            .filter(|n| n.as_str() == "strings" || n.starts_with("strings."))
            .cloned()
            .collect();
        // [Strings] primeiro, depois inglês, depois o resto
        nomes.sort_by_key(|n| match n.as_str() {
            "strings" => 0,
            "strings.0409" => 1,
            _ => 2,
        });
        let mut strings = HashMap::new();
        for n in nomes {
            for l in self.secao(&n) {
                if let Some(k) = &l.chave {
                    strings
                        .entry(k.to_ascii_lowercase())
                        .or_insert_with(|| l.valores.join(","));
                }
            }
        }
        self.strings = strings;
    }

    /// Linhas de uma seção (sem diferenciar maiúsculas).
    pub fn secao<'a>(&'a self, nome: &str) -> impl Iterator<Item = &'a Linha> + 'a {
        let idx = self.indice.get(&nome.to_ascii_lowercase()).cloned().unwrap_or_default();
        idx.into_iter().flat_map(move |i| self.secoes[i].1.iter())
    }

    fn secoes_da_familia(&self, base: &str) -> Vec<String> {
        let base = base.to_ascii_lowercase();
        let ponto = format!("{base}.");
        let mut v: Vec<String> = self
            .indice
            .keys()
            .filter(|n| **n == base || n.starts_with(&ponto))
            .cloned()
            .collect();
        v.sort();
        v
    }

    pub fn tem_secao(&self, nome: &str) -> bool {
        self.indice.contains_key(&nome.to_ascii_lowercase())
    }

    /// Troca `%token%` pelo valor de `[Strings]`.
    pub fn expandir(&self, s: &str) -> String {
        let mut out = String::new();
        let mut resto = s;
        while let Some(i) = resto.find('%') {
            out.push_str(&resto[..i]);
            let depois = &resto[i + 1..];
            match depois.find('%') {
                Some(j) => {
                    let k = &depois[..j];
                    if k.is_empty() {
                        out.push('%');
                    } else if let Some(v) = self.strings.get(&k.to_ascii_lowercase()) {
                        out.push_str(v);
                    } else {
                        out.push_str(k);
                    }
                    resto = &depois[j + 1..];
                }
                None => {
                    out.push_str(&resto[i..]);
                    resto = "";
                }
            }
        }
        out.push_str(resto);
        out.trim().to_string()
    }

    pub fn info_driver(&self) -> InfoDriver {
        let mut info = InfoDriver::default();

        for l in self.secao("version") {
            let Some(k) = l.chave.as_deref() else { continue };
            let k = k.to_ascii_lowercase();
            let v0 = l.valores.first().map(|v| self.expandir(v)).unwrap_or_default();
            if k == "class" {
                info.classe = Some(v0);
            } else if k == "classguid" {
                info.class_guid = Some(v0);
            } else if k == "provider" {
                info.provedor = Some(v0).filter(|s| !s.is_empty());
            } else if k == "driverver" || (k.starts_with("driverver.") && info.data.is_none()) {
                info.data = data_iso(&v0);
                info.versao = l.valores.get(1).map(|v| self.expandir(v)).filter(|s| !s.is_empty());
            } else if k == "catalogfile" || k.starts_with("catalogfile.") {
                if let Some(c) = normalizar_caminho(&[&v0]) {
                    if !info.catalogos.iter().any(|x| x.eq_ignore_ascii_case(&c)) {
                        info.catalogos.push(c);
                    }
                }
            }
        }

        info.modelos = self.modelos();
        info.arquivos = self.arquivos_referenciados(None);
        let mut archs: Vec<Arch> = info.modelos.iter().map(|m| m.arch).collect();
        archs.sort_by_key(|a| a.como_str());
        archs.dedup();
        info.necessarios = archs.into_iter().map(|a| (a, self.necessarios(a))).collect();
        info
    }

    /// Catálogo e arquivos que a instalação em `arch` usa: a seção sem
    /// decoração mais a da plataforma (`SourceDisksFiles.amd64`), e o
    /// `CatalogFile` mais específico (`.NTamd64`, senão `.NT`, senão o geral).
    pub fn necessarios(&self, arch: Arch) -> Vec<String> {
        let mut out = self.arquivos_referenciados(Some(arch));
        let mut cats: Vec<(u8, String)> = Vec::new();
        for l in self.secao("version") {
            let Some(k) = l.chave.as_deref() else { continue };
            let k = k.to_ascii_lowercase();
            let Some(dec) = k.strip_prefix("catalogfile") else { continue };
            let dec = dec.trim_start_matches('.');
            let nivel = match dec {
                "" => 0,
                "nt" => 1,
                d if Arch::de_decoracao(d) == Some(arch) => 2,
                _ => continue,
            };
            let v0 = l.valores.first().map(|v| self.expandir(v)).unwrap_or_default();
            if let Some(c) = normalizar_caminho(&[&v0]) {
                cats.push((nivel, c));
            }
        }
        if let Some(max) = cats.iter().map(|c| c.0).max() {
            for (n, c) in cats {
                if n == max && !out.iter().any(|x| x.eq_ignore_ascii_case(&c)) {
                    out.push(c);
                }
            }
        }
        out
    }

    fn modelos(&self) -> Vec<ModeloInf> {
        let mut out = Vec::new();
        let mut vistos = HashSet::new();
        for l in self.secao("manufacturer") {
            let Some(base) = l.valores.first().map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
            else {
                continue;
            };
            let fabricante = match &l.chave {
                Some(k) => self.expandir(k),
                None => self.expandir(&base),
            };
            let decoracoes: Vec<&String> = l.valores.iter().skip(1).filter(|d| !d.trim().is_empty()).collect();
            let mut secoes: Vec<(String, Arch)> = Vec::new();
            if decoracoes.is_empty() {
                secoes.push((base.clone(), Arch::X86));
            } else {
                for d in &decoracoes {
                    if let Some(a) = Arch::de_decoracao(d) {
                        secoes.push((format!("{base}.{}", d.trim()), a));
                    }
                }
                if !secoes.iter().any(|(_, a)| *a == Arch::X86) && self.tem_secao(&base) {
                    secoes.push((base.clone(), Arch::X86));
                }
            }
            for (sec, arch) in secoes {
                for m in self.secao(&sec) {
                    let Some(desc) = &m.chave else { continue };
                    let Some(inst) = m.valores.first().filter(|v| !v.is_empty()) else { continue };
                    let nome = self.expandir(desc);
                    let hardware_ids: Vec<String> =
                        m.valores.get(1).map(|v| v.trim().to_string()).filter(|v| !v.is_empty()).into_iter().collect();
                    let compatible_ids: Vec<String> = m
                        .valores
                        .iter()
                        .skip(2)
                        .map(|v| v.trim().to_string())
                        .filter(|v| !v.is_empty())
                        .collect();
                    let chave = (nome.clone(), arch, hardware_ids.clone(), inst.to_ascii_lowercase());
                    if !vistos.insert(chave) {
                        continue;
                    }
                    out.push(ModeloInf {
                        fabricante: fabricante.clone(),
                        nome,
                        secao_instalacao: inst.clone(),
                        arch,
                        hardware_ids,
                        compatible_ids,
                    });
                }
            }
        }
        out
    }

    /// Seções da família que valem para `arch` (`None`: todas).
    fn secoes_para(&self, base: &str, arch: Option<Arch>) -> Vec<String> {
        let b = base.to_ascii_lowercase();
        self.secoes_da_familia(base)
            .into_iter()
            .filter(|n| match (arch, n.strip_prefix(&format!("{b}."))) {
                (None, _) | (_, None) => true,
                (Some(a), Some(d)) => {
                    let p = d.split('.').next().unwrap_or("");
                    let de = match p {
                        "x86" => Some(Arch::X86),
                        "amd64" => Some(Arch::Amd64),
                        "arm64" => Some(Arch::Arm64),
                        "ia64" => Some(Arch::Ia64),
                        _ => Arch::de_decoracao(p),
                    };
                    de == Some(a)
                }
            })
            .collect()
    }

    fn arquivos_referenciados(&self, arch: Option<Arch>) -> Vec<String> {
        // diskid = descrição, [arquivo-marca ou .cab], [não usado], [caminho], ...
        // Quando o segundo campo é um .cab (Epson e outros), os arquivos desse
        // disco estão dentro dele: o pacote guarda o .cab, não os arquivos soltos.
        let mut discos: HashMap<String, (String, Option<String>)> = HashMap::new();
        for sec in self.secoes_para("sourcedisksnames", arch) {
            for l in self.secao(&sec) {
                let Some(id) = &l.chave else { continue };
                let caminho = l.valores.get(3).map(|v| self.expandir(v)).unwrap_or_default();
                let cab = l
                    .valores
                    .get(1)
                    .map(|v| self.expandir(v).trim().to_string())
                    .filter(|v| v.to_ascii_lowercase().ends_with(".cab"));
                // Com plataforma, a seção decorada vence a geral (como no Windows).
                if arch.is_some() && sec.contains('.') {
                    discos.insert(id.trim().to_string(), (caminho, cab));
                } else {
                    discos.entry(id.trim().to_string()).or_insert((caminho, cab));
                }
            }
        }
        let mut out = Vec::new();
        let mut vistos = HashSet::new();
        for sec in self.secoes_para("sourcedisksfiles", arch) {
            for l in self.secao(&sec) {
                let (nome, disco, subdir) = match &l.chave {
                    Some(k) => (
                        self.expandir(k),
                        l.valores.first().cloned().unwrap_or_default(),
                        l.valores.get(1).map(|v| self.expandir(v)).unwrap_or_default(),
                    ),
                    None => match l.valores.first() {
                        Some(v) => (self.expandir(v), String::new(), String::new()),
                        None => continue,
                    },
                };
                let (base, cab) = discos.get(disco.trim()).cloned().unwrap_or_default();
                let c = match &cab {
                    Some(cab) => normalizar_caminho(&[&base, cab]),
                    None => normalizar_caminho(&[&base, &subdir, &nome]),
                };
                if let Some(c) = c {
                    if vistos.insert(c.to_ascii_lowercase()) {
                        out.push(c);
                    }
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    const HP: &str = r#"
; Exemplo no estilo HP
[Version]
Signature="$Windows NT$"
Provider=%HP%
Class=Printer
ClassGUID={4D36E979-E325-11CE-BFC1-08002BE10318}
DriverVer=06/21/2023,49.6.4570.23083
CatalogFile=hpdj2700.cat

[Manufacturer]
%HP%=HP, NTamd64, NTx86

[HP.NTamd64]
"HP DeskJet 2700 series" = DJ2700.GPD, USBPRINT\HPDeskJet_27009F3C, WSDPRINT\HPDeskJet_27009F3C
%MODELO_PCL% = DJ2700PCL, USBPRINT\HPDeskJet_2700PCL1A2B ; comentário

[HP.NTx86]
"HP DeskJet 2700 series" = DJ2700.GPD, USBPRINT\HPDeskJet_27009F3C

[SourceDisksNames.amd64]
1 = %DISCO%,,,\amd64

[SourceDisksFiles.amd64]
hpdj2700.gpd = 1
hpcui.dll = 1,lib
LEIAME.txt = 1

[Strings]
HP="HP"
MODELO_PCL="HP DeskJet 2700 \
PCL"
DISCO="Disco 1"
"#;

    #[test]
    fn necessarios_por_arquitetura() {
        let t = "[Version]\nClass=Printer\nCatalogFile=geral.cat\nCatalogFile.NTamd64=x64.cat\n\
                 [Manufacturer]\nM=M,NTamd64,NTx86\n[M.NTamd64]\nA=a,ID\n[M.NTx86]\nA=a,ID\n\
                 [SourceDisksNames.x86]\n1=d,,,\\i386\n[SourceDisksNames.amd64]\n1=d,,,\\amd64\n\
                 [SourceDisksFiles]\ncomum.gpd=1\n[SourceDisksFiles.x86]\nd32.dll=1\n[SourceDisksFiles.amd64]\nd64.dll=1\n";
        let info = Inf::parse(t).info_driver();
        let n = |a: Arch| info.necessarios.iter().find(|x| x.0 == a).unwrap().1.clone();
        assert_eq!(n(Arch::Amd64), vec!["amd64/comum.gpd", "amd64/d64.dll", "x64.cat"]);
        assert_eq!(n(Arch::X86), vec!["i386/comum.gpd", "i386/d32.dll", "geral.cat"]);
    }

    #[test]
    fn le_inf_hp() {
        let inf = Inf::parse(HP);
        let info = inf.info_driver();
        assert_eq!(info.classe.as_deref(), Some("Printer"));
        assert_eq!(info.provedor.as_deref(), Some("HP"));
        assert_eq!(info.data.as_deref(), Some("2023-06-21"));
        assert_eq!(info.versao.as_deref(), Some("49.6.4570.23083"));
        assert_eq!(info.catalogos, vec!["hpdj2700.cat"]);
        assert_eq!(info.modelos.len(), 3);
        let m = &info.modelos[0];
        assert_eq!(m.nome, "HP DeskJet 2700 series");
        assert_eq!(m.arch, Arch::Amd64);
        assert_eq!(m.hardware_ids, vec!["USBPRINT\\HPDeskJet_27009F3C"]);
        assert_eq!(m.compatible_ids, vec!["WSDPRINT\\HPDeskJet_27009F3C"]);
        assert_eq!(info.modelos[1].nome, "HP DeskJet 2700 PCL");
        assert_eq!(info.modelos[2].arch, Arch::X86);
        assert_eq!(info.arquivos, vec!["amd64/hpdj2700.gpd", "amd64/lib/hpcui.dll", "amd64/LEIAME.txt"]);
        assert!(info.classe_aceita(&["Printer".into()]));
        assert!(!info.classe_aceita(&["Image".into()]));
    }

    #[test]
    fn utf16_e_guid() {
        let texto = "[Version]\r\nClassGuid={4d36e979-e325-11ce-bfc1-08002be10318}\r\n[Manufacturer]\r\nEpson=EP\r\n[EP]\r\n\"EPSON L3150\"=L3150,USBPRINT\\EPSONL3150_SERIES1A2B\r\n";
        let mut bytes = vec![0xFF, 0xFE];
        for u in texto.encode_utf16() {
            bytes.extend_from_slice(&u.to_le_bytes());
        }
        let info = Inf::parse(&decodificar(&bytes)).info_driver();
        assert!(info.classe_aceita(&["printer".into()]));
        assert_eq!(info.modelos[0].fabricante, "Epson");
        assert_eq!(info.modelos[0].arch, Arch::X86);
        assert!(info.arquivos.is_empty());
    }

    #[test]
    fn recusa_caminho_para_fora() {
        assert_eq!(normalizar_caminho(&["\\x64", "..", "a.dll"]), None);
        assert_eq!(normalizar_caminho(&["", "", "a.dll"]).as_deref(), Some("a.dll"));
    }

    #[test]
    fn arquivos_dentro_de_cab() {
        let txt = "[Version]\nClass=Printer\nCatalogFile=E_WF1YOE.CAT\n\n\
[SourceDisksNames]\n1=%L%,,\n2=%L%,E_WF1YOE.CAB,\n3=%L%,E_WL0YNE.CAB,\n\n\
[SourceDisksFiles]\nE_WF1YOE.CAT=1\nE_YLMBYOE.DLL=2\nE_FJBYOE.DLL=2\nE_WLANG.DLL=3\n\n[Strings]\nL=\"EPSON\"\n";
        let info = Inf::parse(txt).info_driver();
        assert_eq!(info.arquivos, vec!["E_WF1YOE.CAT", "E_WF1YOE.CAB", "E_WL0YNE.CAB"]);
    }
}
