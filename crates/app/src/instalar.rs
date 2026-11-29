//! Instalação do driver baixado (Windows) e utilidades de impressão.

use std::path::Path;

/// Escapa texto para dentro de aspas simples do PowerShell.
#[allow(dead_code)]
fn ps(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

#[allow(dead_code)] // fora do Windows só a pasta é usada
pub struct Pedido<'a> {
    pub pasta: &'a Path,
    pub inf: &'a str,
    pub modelo: &'a str,
    /// IP da impressora de rede (cria porta TCP/IP e fila).
    pub ip: Option<&'a str>,
    /// Instalar mesmo se a assinatura do catálogo não for válida.
    pub aceitar_sem_assinatura: bool,
}

/// Confere a assinatura de todos os `.cat` do pacote com o próprio Windows.
#[cfg(windows)]
pub fn conferir_assinatura(pasta: &Path) -> Result<String, String> {
    let script = format!(
        "$c = @(Get-ChildItem -LiteralPath {} -Recurse -Filter *.cat); \
         if ($c.Count -eq 0) {{ 'SEM_CATALOGO'; exit 0 }}; \
         foreach ($f in $c) {{ $s = Get-AuthenticodeSignature -LiteralPath $f.FullName; \
           \"$($s.Status)|$($s.SignerCertificate.Subject)\" }}",
        ps(&pasta.display().to_string())
    );
    let saida = crate::detectar::powershell(&script)?;
    let linhas: Vec<&str> = saida.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    if linhas.first() == Some(&"SEM_CATALOGO") {
        return Err("o pacote não tem catálogo de assinatura".into());
    }
    for l in &linhas {
        let (status, quem) = l.split_once('|').unwrap_or((l, ""));
        if status != "Valid" {
            return Err(format!("assinatura {status} ({quem})"));
        }
    }
    Ok(linhas.first().and_then(|l| l.split_once('|')).map(|(_, q)| q.to_string()).unwrap_or_default())
}

#[cfg(windows)]
pub fn instalar(p: &Pedido, log: &mut dyn FnMut(String)) -> Result<String, String> {
    use crate::detectar::powershell;

    log("Conferindo a assinatura digital com o Windows...".into());
    match conferir_assinatura(p.pasta) {
        Ok(quem) => log(format!("Assinatura válida: {quem}")),
        Err(e) if p.aceitar_sem_assinatura => log(format!("Atenção: {e}. Instalando mesmo assim (opção marcada).")),
        Err(e) => return Err(format!("{e}. Marque \"Aceitar driver sem assinatura válida\" se confia neste pacote.")),
    }

    let inf = p.pasta.join(p.inf);
    log("Adicionando o driver ao Windows (pnputil)...".into());
    let saida = powershell(&format!(
        "$o = & pnputil.exe /add-driver {} /install 2>&1 | Out-String; \"$LASTEXITCODE`n$o\"",
        ps(&inf.display().to_string())
    ))?;
    let codigo: i64 = saida.lines().next().and_then(|l| l.trim().parse().ok()).unwrap_or(-1);
    for l in saida.lines().skip(1).filter(|l| !l.trim().is_empty()).take(12) {
        log(format!("  {}", l.trim()));
    }
    // 0 = ok, 259 = nenhum aparelho atualizado (ainda assim entrou no repositório), 3010 = reiniciar
    if !matches!(codigo, 0 | 259 | 3010) {
        return Err(format!("pnputil falhou (código {codigo})"));
    }

    log(format!("Registrando o driver de impressão \"{}\"...", p.modelo));
    if let Err(e) = powershell(&format!("Add-PrinterDriver -Name {} -ErrorAction Stop", ps(p.modelo))) {
        log(format!("  aviso: {e}"));
    }

    if let Some(ip) = p.ip {
        let porta = format!("IP_{ip}");
        log(format!("Criando a porta {porta} e a impressora..."));
        powershell(&format!(
            "if (-not (Get-PrinterPort -Name {porta} -ErrorAction SilentlyContinue)) {{ Add-PrinterPort -Name {porta} -PrinterHostAddress {ip} -ErrorAction Stop }}; \
             if (-not (Get-Printer -Name {nome} -ErrorAction SilentlyContinue)) {{ Add-Printer -Name {nome} -DriverName {nome} -PortName {porta} -ErrorAction Stop }}",
            porta = ps(&porta),
            ip = ps(ip),
            nome = ps(p.modelo),
        ))?;
    }
    let mut msg = format!("Driver \"{}\" instalado.", p.modelo);
    if codigo == 3010 {
        msg.push_str(" O Windows pede reinicialização.");
    }
    Ok(msg)
}

#[cfg(not(windows))]
pub fn instalar(p: &Pedido, _log: &mut dyn FnMut(String)) -> Result<String, String> {
    abrir_pasta(p.pasta);
    Err("A instalação automática é só no Windows. A pasta com o driver foi aberta.".into())
}

#[cfg(windows)]
pub fn pagina_teste(nome: &str) -> Result<(), String> {
    crate::detectar::powershell(&format!(
        "$p = Get-CimInstance Win32_Printer | Where-Object {{ $_.Name -eq {} }}; \
         if (-not $p) {{ throw 'impressora não encontrada' }}; Invoke-CimMethod -InputObject $p -MethodName PrintTestPage | Out-Null",
        ps(nome)
    ))
    .map(|_| ())
}

#[cfg(not(windows))]
pub fn pagina_teste(_nome: &str) -> Result<(), String> {
    Err("disponível só no Windows".into())
}

/// Para o spooler, limpa a fila travada e liga de novo.
#[cfg(windows)]
pub fn reparar_spooler() -> Result<String, String> {
    crate::detectar::powershell(
        "Stop-Service -Name Spooler -Force -ErrorAction Stop; \
         $n = @(Get-ChildItem \"$env:SystemRoot\\System32\\spool\\PRINTERS\" -File -ErrorAction SilentlyContinue).Count; \
         Remove-Item \"$env:SystemRoot\\System32\\spool\\PRINTERS\\*\" -Force -ErrorAction SilentlyContinue; \
         Start-Service -Name Spooler -ErrorAction Stop; \"$n\"",
    )
    .map(|n| format!("Spooler reiniciado; {} trabalho(s) travado(s) removido(s).", n.trim()))
}

#[cfg(not(windows))]
pub fn reparar_spooler() -> Result<String, String> {
    Err("disponível só no Windows".into())
}

pub fn abrir_pasta(p: &Path) {
    let prog = if cfg!(windows) {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let _ = std::process::Command::new(prog).arg(p).spawn();
}

/// Abre o instalador de um aplicativo (o Windows pede permissão se precisar).
pub fn abrir_programa(p: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        crate::detectar::powershell(&format!("Start-Process -FilePath {}", ps(&p.display().to_string())))?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        abrir_pasta(p.parent().unwrap_or(p));
        Ok(())
    }
}

pub fn abrir_url(u: &str) {
    if cfg!(windows) {
        let _ = std::process::Command::new("rundll32").args(["url.dll,FileProtocolHandler", u]).spawn();
    } else {
        abrir_pasta(Path::new(u));
    }
}
