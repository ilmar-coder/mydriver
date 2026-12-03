//! Abre instaladores e arquivos compactados (`.zip`, `.rar`, `.7z`, `.cab`,
//! `.msi`, `.exe` autoextraíveis, Inno Setup, InstallShield, `.tar.gz`, `.iso`).
//!
//! Nada é executado: os `.exe` só são *desempacotados*. O `.zip` é aberto
//! em Rust puro; o resto usa ferramentas livres instaladas no sistema
//! (7-Zip, bsdtar, unar, innoextract, unshield), cada uma com tempo limite.

use anyhow::{anyhow, bail, Context, Result};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const TEMPO_LIMITE: Duration = Duration::from_secs(30 * 60);

#[derive(Debug, Clone, Default)]
pub struct Ferramentas {
    pub sete_zip: Option<PathBuf>,
    pub bsdtar: Option<PathBuf>,
    pub unar: Option<PathBuf>,
    pub innoextract: Option<PathBuf>,
    pub unshield: Option<PathBuf>,
    /// unrar oficial (o 7-Zip do Debian vem sem RAR, e o unar não abre todo RAR5).
    pub unrar: Option<PathBuf>,
    /// Senhas para compactados protegidos, na ordem de tentativa.
    pub senhas: Vec<String>,
}

fn procurar(nomes: &[&str]) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        for n in nomes {
            let p = dir.join(n);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

impl Ferramentas {
    pub fn detectar() -> Ferramentas {
        Ferramentas {
            sete_zip: procurar(&["7zz", "7z", "7za"]),
            bsdtar: procurar(&["bsdtar"]),
            unar: procurar(&["unar"]),
            innoextract: procurar(&["innoextract"]),
            unshield: procurar(&["unshield"]),
            unrar: procurar(&["unrar"]),
            senhas: vec![],
        }
    }

    pub fn relatorio(&self) -> Vec<(&'static str, Option<&PathBuf>, &'static str)> {
        vec![
            ("7-Zip", self.sete_zip.as_ref(), "rar/7z/cab/msi/exe autoextraível/iso  (apt install 7zip)"),
            ("bsdtar", self.bsdtar.as_ref(), "tar/gz/cab/iso  (apt install libarchive-tools)"),
            ("unar", self.unar.as_ref(), "rar e instaladores diversos  (apt install unar)"),
            ("innoextract", self.innoextract.as_ref(), "instaladores Inno Setup  (apt install innoextract)"),
            ("unshield", self.unshield.as_ref(), "cabs InstallShield  (apt install unshield)"),
            ("unrar", self.unrar.as_ref(), "rar (o 7-Zip do Debian não abre)  (apt install unrar, do non-free)"),
        ]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tipo {
    Zip,
    Rar,
    SeteZ,
    Cab,
    InstallShield,
    Msi,
    Exe,
    Gzip,
    Tar,
    Iso,
}

const EXTENSOES: &[&str] = &[
    "zip", "rar", "7z", "cab", "msi", "exe", "gz", "tgz", "tar", "iso", "bz2", "xz",
];

/// Diz se vale a pena tentar abrir o arquivo (pela extensão e pelos bytes iniciais).
pub fn identificar(p: &Path) -> Option<Tipo> {
    let ext = p.extension()?.to_str()?.to_ascii_lowercase();
    if !EXTENSOES.contains(&ext.as_str()) {
        return None;
    }
    let mut cab = [0u8; 8];
    let mut f = File::open(p).ok()?;
    let n = f.read(&mut cab).ok()?;
    let c = &cab[..n];
    if c.starts_with(b"PK\x03\x04") || c.starts_with(b"PK\x05\x06") {
        return Some(if ext == "exe" { Tipo::Exe } else { Tipo::Zip });
    }
    if c.starts_with(b"Rar!\x1a\x07") {
        return Some(Tipo::Rar);
    }
    if c.starts_with(&[0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C]) {
        return Some(Tipo::SeteZ);
    }
    if c.starts_with(b"MSCF") {
        return Some(Tipo::Cab);
    }
    if c.starts_with(b"ISc(") {
        return Some(Tipo::InstallShield);
    }
    if c.starts_with(&[0xD0, 0xCF, 0x11, 0xE0]) && ext == "msi" {
        return Some(Tipo::Msi);
    }
    if c.starts_with(b"MZ") && ext == "exe" {
        return Some(Tipo::Exe);
    }
    if c.starts_with(&[0x1F, 0x8B]) || c.starts_with(b"BZh") || c.starts_with(&[0xFD, b'7', b'z', b'X', b'Z']) {
        return Some(Tipo::Gzip);
    }
    if ext == "tar" {
        return Some(Tipo::Tar);
    }
    if ext == "iso" {
        return Some(Tipo::Iso);
    }
    None
}

/// Extrai `arquivo` para `destino` (criado aqui). Devolve os bytes extraídos.
/// `limite` é o máximo de bytes que a extração pode ocupar.
pub fn extrair(f: &Ferramentas, arquivo: &Path, destino: &Path, limite: u64) -> Result<u64> {
    let tipo = identificar(arquivo).ok_or_else(|| anyhow!("tipo não reconhecido"))?;
    std::fs::create_dir_all(destino)?;
    let resultado = match tipo {
        Tipo::Zip => extrair_zip(arquivo, destino, limite).or_else(|e| {
            limpar(destino);
            externo_geral(f, arquivo, destino).map_err(|e2| anyhow!("{e}; {e2}"))
        }),
        Tipo::InstallShield => match &f.unshield {
            Some(u) => rodar(Command::new(u).arg("-d").arg(destino).arg("x").arg(arquivo)),
            None => Err(anyhow!("instale o unshield para abrir cabs InstallShield")),
        },
        Tipo::Exe => extrair_exe(f, arquivo, destino),
        Tipo::Rar if f.unrar.is_some() => extrair_rar(f, arquivo, destino).or_else(|e| {
            limpar(destino);
            externo_geral(f, arquivo, destino).map_err(|e2| anyhow!("unrar: {e}; {e2}"))
        }),
        _ => match f.sete_zip.as_deref().filter(|s| criptografado(s, arquivo)) {
            Some(s) => com_senha(f, s, arquivo, destino),
            None => externo_geral(f, arquivo, destino),
        },
    };
    if let Err(e) = resultado {
        limpar(destino);
        return Err(e);
    }
    remover_links(destino);
    let total = tamanho_pasta(destino);
    if total == 0 {
        limpar(destino);
        bail!("nada extraído");
    }
    if total > limite {
        limpar(destino);
        bail!("extração passou do limite ({} MB)", total / 1_000_000);
    }
    Ok(total)
}

fn limpar(destino: &Path) {
    let _ = std::fs::remove_dir_all(destino);
    let _ = std::fs::create_dir_all(destino);
}

fn extrair_zip(arquivo: &Path, destino: &Path, limite: u64) -> Result<()> {
    let mut z = zip::ZipArchive::new(File::open(arquivo)?)?;
    let mut total = 0u64;
    for i in 0..z.len() {
        let mut e = z.by_index(i)?;
        if e.encrypted() {
            bail!("zip com senha");
        }
        let Some(rel) = e.enclosed_name() else { continue };
        let alvo = destino.join(rel);
        if e.is_dir() {
            std::fs::create_dir_all(&alvo)?;
            continue;
        }
        if e.is_symlink() {
            continue;
        }
        if let Some(p) = alvo.parent() {
            std::fs::create_dir_all(p)?;
        }
        let mut out = File::create(&alvo)?;
        let mut leitor = (&mut e).take(limite.saturating_sub(total) + 1);
        let n = std::io::copy(&mut leitor, &mut out)?;
        total += n;
        if total > limite {
            bail!("zip passou do limite de extração");
        }
    }
    Ok(())
}

/// Formatos que o 7-Zip enxerga no arquivo, de fora para dentro. Um
/// autoextraível (WinZip, 7-Zip SFX...) aparece como `PE` seguido de `zip`.
fn tipos_7z(sete: &Path, arquivo: &Path) -> Vec<String> {
    let Ok(out) = Command::new(sete)
        .args(["l", "-slt", "-pmydriver", "-bd"])
        .arg(arquivo)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    else {
        return vec![];
    };
    let txt = String::from_utf8_lossy(&out.stdout);
    // Os "Type = " ficam no cabeçalho, antes da lista de arquivos ("----------").
    txt.lines()
        .take_while(|l| !l.starts_with("----------"))
        .filter_map(|l| l.strip_prefix("Type = ").map(|t| t.trim().to_string()))
        .collect()
}

fn so_programa(t: &str) -> bool {
    matches!(t, "PE" | "COFF" | "TE" | "ELF" | "MachO")
}

fn extrair_exe(f: &Ferramentas, arquivo: &Path, destino: &Path) -> Result<()> {
    let mut erros = Vec::new();
    if let Some(s) = &f.sete_zip {
        // Num PE comum o 7-Zip "abriria" só as seções do programa; só vale
        // abrir direto quando ele enxerga um compactado de verdade.
        match tipos_7z(s, arquivo).iter().any(|t| !so_programa(t)) {
            true if criptografado(s, arquivo) => return com_senha(f, s, arquivo, destino),
            true => {
                match rodar(&mut sete_x(s, arquivo, destino)) {
                    Ok(()) => return Ok(()),
                    Err(e) => erros.push(format!("7z: {e}")),
                }
            }
            _ => {}
        }
    }
    if let Some(i) = &f.innoextract {
        limpar(destino);
        match rodar(Command::new(i).args(["--silent", "--output-dir"]).arg(destino).arg(arquivo)) {
            Ok(()) => return Ok(()),
            Err(e) => erros.push(format!("innoextract: {e}")),
        }
    }
    if let Some(u) = &f.unar {
        limpar(destino);
        match rodar(Command::new(u).args(["-q", "-f", "-p", "mydriver", "-o"]).arg(destino).arg(arquivo)) {
            Ok(()) => return Ok(()),
            Err(e) => erros.push(format!("unar: {e}")),
        }
    }
    // Última tentativa: procurar compactados embutidos em qualquer ponto do
    // .exe (cab/zip/7z no fim do arquivo ou nos recursos), como fazem muitos
    // instaladores de fabricante. O que for achado é aberto depois pela ingestão.
    if let Some(s) = &f.sete_zip {
        limpar(destino);
        let mut c = Command::new(s);
        c.args(["x", "-t#", "-y", "-bd", "-pmydriver"]).arg(format!("-o{}", destino.display())).arg(arquivo);
        // O 7-Zip sai com erro quando não acha nada além do próprio programa;
        // só o tempo limite é falha de verdade.
        match rodar(&mut c) {
            Err(e) if e.to_string().contains("tempo limite") => erros.push(format!("7z (embutidos): {e}")),
            _ if manter_embutidos(arquivo, destino) > 0 => return Ok(()),
            _ => {
                limpar(destino);
                bail!("executável comum (nenhum instalador ou compactado dentro)");
            }
        }
        limpar(destino);
    }
    if erros.is_empty() {
        bail!("executável comum (não é instalador desempacotável)");
    }
    bail!("{}", erros.join("; "))
}

fn comeca_com(p: &Path, assinatura: &[u8]) -> bool {
    let mut b = vec![0u8; assinatura.len()];
    File::open(p).and_then(|mut f| f.read_exact(&mut b)).is_ok() && b == assinatura
}

/// Do que a procura de embutidos soltou, fica só o que dá para abrir. Sai o
/// próprio programa (quase do tamanho do original), que abriria em círculo.
fn manter_embutidos(original: &Path, destino: &Path) -> usize {
    let tam = original.metadata().map(|m| m.len()).unwrap_or(0);
    let mut ficaram = 0;
    for e in std::fs::read_dir(destino).into_iter().flatten().flatten() {
        let p = e.path();
        let len = e.metadata().map(|m| m.len()).unwrap_or(0);
        // o próprio programa sai como um PE quase do tamanho do original
        let o_programa = len * 10 >= tam * 9 && comeca_com(&p, b"MZ");
        let util = e.file_type().map(|t| t.is_file()).unwrap_or(false) && !o_programa && identificar(&p).is_some();
        if util {
            ficaram += 1;
        } else if p.is_dir() {
            let _ = std::fs::remove_dir_all(&p);
        } else {
            let _ = std::fs::remove_file(&p);
        }
    }
    ficaram
}

/// O 7-Zip diz que o conteúdo (ou a lista de arquivos) está cifrado.
pub fn criptografado(sete: &Path, arquivo: &Path) -> bool {
    let Ok(out) = Command::new(sete)
        .args(["l", "-slt", "-bd", "-p\u{1}"])
        .arg(arquivo)
        .stdin(Stdio::null())
        .output()
    else {
        return false;
    };
    let txt = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    txt.contains("Encrypted = +") || txt.contains("Wrong password") || txt.contains("7zAES")
}

/// Compactado com senha: tenta cada senha conhecida até uma abrir.
fn com_senha(f: &Ferramentas, sete: &Path, arquivo: &Path, destino: &Path) -> Result<()> {
    if f.senhas.is_empty() {
        bail!("arquivo protegido por senha: use \"Tentar de novo\" na fila do painel e informe a senha");
    }
    for s in &f.senhas {
        limpar(destino);
        let mut c = Command::new(sete);
        c.args(["x", "-y", "-bd"]).arg(format!("-p{s}")).arg(format!("-o{}", destino.display())).arg(arquivo);
        match rodar(&mut c) {
            Ok(()) => return Ok(()),
            Err(e) if crate::cancelar::pedido() => return Err(e),
            Err(_) => {}
        }
    }
    limpar(destino);
    bail!(
        "arquivo protegido por senha: {} senha(s) tentada(s), nenhuma serviu. Use \"Tentar de novo\" na fila do painel e informe a senha certa",
        f.senhas.len()
    )
}

/// .rar com o unrar oficial: sem senha e, se não abrir, com cada senha conhecida.
fn extrair_rar(f: &Ferramentas, arquivo: &Path, destino: &Path) -> Result<()> {
    let u = f.unrar.as_ref().ok_or_else(|| anyhow!("unrar não instalado"))?;
    let mut dest = destino.as_os_str().to_owned();
    dest.push("/");
    // "-p-": nunca perguntar senha
    let senhas = std::iter::once("-p-".to_string()).chain(f.senhas.iter().map(|s| format!("-p{s}")));
    let mut ultimo = None;
    for (i, p) in senhas.enumerate() {
        if i > 0 {
            limpar(destino);
        }
        let mut c = Command::new(u);
        c.args(["x", "-y", "-o+", "-idq", &p]).arg(arquivo).arg(&dest);
        match rodar(&mut c) {
            Ok(()) => return Ok(()),
            Err(e) if crate::cancelar::pedido() => return Err(e),
            Err(e) => ultimo = Some(e),
        }
    }
    // unrar sai com 11 quando a senha está errada/faltando
    match ultimo {
        Some(e) if e.to_string().contains("11") => bail!(
            "arquivo protegido por senha: use \"Tentar de novo\" na fila do painel e informe a senha"
        ),
        Some(e) => Err(e),
        None => bail!("unrar não abriu"),
    }
}

fn sete_x(s: &Path, arquivo: &Path, destino: &Path) -> Command {
    let mut c = Command::new(s);
    c.args(["x", "-y", "-bd", "-pmydriver"]).arg(format!("-o{}", destino.display())).arg(arquivo);
    c
}

fn externo_geral(f: &Ferramentas, arquivo: &Path, destino: &Path) -> Result<()> {
    let mut erros = Vec::new();
    if let Some(s) = &f.sete_zip {
        match rodar(&mut sete_x(s, arquivo, destino)) {
            Ok(()) => return Ok(()),
            Err(e) => erros.push(format!("7z: {e}")),
        }
    }
    if let Some(b) = &f.bsdtar {
        limpar(destino);
        match rodar(Command::new(b).arg("-xf").arg(arquivo).arg("-C").arg(destino)) {
            Ok(()) => return Ok(()),
            Err(e) => erros.push(format!("bsdtar: {e}")),
        }
    }
    if let Some(u) = &f.unar {
        limpar(destino);
        match rodar(Command::new(u).args(["-q", "-f", "-p", "mydriver", "-o"]).arg(destino).arg(arquivo)) {
            Ok(()) => return Ok(()),
            Err(e) => erros.push(format!("unar: {e}")),
        }
    }
    if erros.is_empty() {
        bail!("nenhuma ferramenta de extração instalada (rode `mydriver ferramentas`)");
    }
    bail!("{}", erros.join("; "))
}

/// Roda um comando sem entrada (nunca fica esperando senha) e com tempo limite.
fn rodar(c: &mut Command) -> Result<()> {
    let mut filho = c
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("falha ao iniciar ferramenta")?;
    let inicio = Instant::now();
    loop {
        if let Some(st) = filho.try_wait()? {
            if st.success() {
                return Ok(());
            }
            bail!("saiu com {st}");
        }
        if crate::cancelar::pedido() {
            let _ = filho.kill();
            let _ = filho.wait();
            bail!("{}", crate::cancelar::MENSAGEM);
        }
        if inicio.elapsed() > TEMPO_LIMITE {
            let _ = filho.kill();
            let _ = filho.wait();
            bail!("tempo limite");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Apaga links simbólicos criados pela extração (podem apontar para fora).
fn remover_links(dir: &Path) {
    for e in walkdir::WalkDir::new(dir).follow_links(false).into_iter().flatten() {
        if e.path_is_symlink() {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

pub fn tamanho_pasta(dir: &Path) -> u64 {
    walkdir::WalkDir::new(dir)
        .follow_links(false)
        .into_iter()
        .flatten()
        .filter(|e| e.file_type().is_file())
        .filter_map(|e| e.metadata().ok())
        .map(|m| m.len())
        .sum()
}
