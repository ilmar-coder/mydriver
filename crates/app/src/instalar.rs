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
    /// Classe do .inf (Printer, Image...): só impressora ganha driver de impressão.
    pub classe: Option<&'a str>,
    /// Hardware IDs do aparelho USB (o que casou com o driver primeiro).
    pub hardware_ids: Vec<String>,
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

/// Instala o driver no aparelho com este Hardware ID (UpdateDriverForPlugAndPlayDevices,
/// a mesma função que o Gerenciador de Dispositivos usa). Devolve se pede reiniciar.
#[cfg(windows)]
fn atualizar_aparelho(hardware_id: &str, inf: &Path) -> Result<bool, String> {
    let script = format!(
        r#"Add-Type -TypeDefinition @'
using System; using System.Runtime.InteropServices;
public static class NovoDev {{
  [DllImport("newdev.dll", CharSet = CharSet.Unicode, SetLastError = true)]
  public static extern bool UpdateDriverForPlugAndPlayDevicesW(IntPtr hwnd, string id, string inf, uint flags, out bool reiniciar);
}}
'@
$r = $false
if (-not [NovoDev]::UpdateDriverForPlugAndPlayDevicesW([IntPtr]::Zero, {hw}, {inf}, 1, [ref]$r)) {{
  $e = [Runtime.InteropServices.Marshal]::GetLastWin32Error()
  if ($e -eq 0xE000020B) {{ throw 'o aparelho não está conectado agora' }}
  throw ('erro do Windows 0x{{0:X8}}' -f $e)
}}
"$r""#,
        hw = ps(hardware_id),
        inf = ps(&inf.display().to_string()),
    );
    let saida = crate::detectar::powershell(&script)?;
    Ok(saida.trim().eq_ignore_ascii_case("true"))
}

/// Roda um passo da instalação mostrando quanto tempo levou.
#[cfg(windows)]
fn passo<T>(log: &mut dyn FnMut(String), nome: &str, f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    log(format!("▶ {nome}..."));
    let t = std::time::Instant::now();
    let r = f();
    let s = t.elapsed().as_secs_f32();
    match &r {
        Ok(_) => log(format!("✓ {nome} ({s:.0} s)")),
        Err(e) => log(format!("✗ {nome} ({s:.0} s): {e}")),
    }
    r
}

#[cfg(windows)]
pub fn instalar(p: &Pedido, log: &mut dyn FnMut(String)) -> Result<String, String> {
    use crate::detectar::powershell;

    match passo(log, "Conferindo a assinatura digital com o Windows", || conferir_assinatura(p.pasta)) {
        Ok(quem) => log(format!("  assinada por: {quem}")),
        Err(e) if p.aceitar_sem_assinatura => log(format!("  atenção: {e}. Instalando mesmo assim (opção marcada).")),
        Err(e) => return Err(format!("{e}. Marque \"Aceitar driver sem assinatura válida\" se confia neste pacote.")),
    }

    // Só registra o pacote no repositório de drivers do Windows. O "/install"
    // fazia o Windows procurar e instalar em todo aparelho compatível
    // (e às vezes consultar o Windows Update), o que levava vários minutos.
    let inf = p.pasta.join(p.inf);
    let saida = passo(log, "Registrando o driver no Windows (pnputil)", || {
        powershell(&format!(
            "$o = & pnputil.exe /add-driver {} 2>&1 | Out-String; \"$LASTEXITCODE`n$o\"",
            ps(&inf.display().to_string())
        ))
    })?;
    let codigo: i64 = saida.lines().next().and_then(|l| l.trim().parse().ok()).unwrap_or(-1);
    let publicado = saida
        .lines()
        .find_map(|l| l.split_once(':').filter(|(k, _)| k.to_lowercase().contains("publi")).map(|(_, v)| v.trim().to_string()));
    if let Some(oem) = &publicado {
        log(format!("  pacote no Windows: {oem}"));
    }
    let mut reiniciar = codigo == 3010;
    if !matches!(codigo, 0 | 259 | 3010) {
        for l in saida.lines().skip(1).filter(|l| !l.trim().is_empty()).take(8) {
            log(format!("  {}", l.trim()));
        }
        return Err(format!("pnputil falhou (código {codigo})"));
    }

    let impressora = p.classe.is_none_or(|c| c.eq_ignore_ascii_case("printer"));
    if impressora {
        // O nome é o do modelo no .inf; o Windows pega o driver já registrado.
        if let Err(e) = passo(log, &format!("Criando o driver de impressão \"{}\"", p.modelo), || {
            powershell(&format!("Add-PrinterDriver -Name {} -ErrorAction Stop", ps(p.modelo)))
        }) {
            log(format!("  aviso: {e}"));
        }
    }

    if let Some(ip) = p.ip {
        let porta = format!("IP_{ip}");
        passo(log, &format!("Criando a porta {porta} e a impressora"), || {
            powershell(&format!(
                "if (-not (Get-PrinterPort -Name {porta} -ErrorAction SilentlyContinue)) {{ Add-PrinterPort -Name {porta} -PrinterHostAddress {ip} -ErrorAction Stop }}; \
                 if (-not (Get-Printer -Name {nome} -ErrorAction SilentlyContinue)) {{ Add-Printer -Name {nome} -DriverName {nome} -PortName {porta} -ErrorAction Stop }}",
                porta = ps(&porta),
                ip = ps(ip),
                nome = ps(p.modelo),
            ))
        })?;
    } else {
        // USB: instala só no aparelho detectado, pelo ID dele (troca até o
        // driver genérico que o Windows tenha posto). Sem ID, pede ao Windows
        // para reconhecer os aparelhos de novo.
        let r = if p.hardware_ids.is_empty() {
            passo(log, "Procurando o aparelho USB", || {
                powershell("$o = & pnputil.exe /scan-devices 2>&1 | Out-String; if ($LASTEXITCODE -ne 0) { throw $o }")
                    .map(|_| ())
            })
        } else {
            passo(log, "Ligando o driver ao aparelho USB", || {
                let mut ultimo = String::new();
                for hw in &p.hardware_ids {
                    match atualizar_aparelho(hw, &inf) {
                        Ok(r) => {
                            reiniciar |= r;
                            return Ok(());
                        }
                        Err(e) => ultimo = e,
                    }
                }
                Err(ultimo)
            })
        };
        if let Err(e) = r {
            log(format!("  aviso: {e} (desconecte e conecte o cabo USB, se a impressora não aparecer)"));
        }
    }
    let mut msg = format!("Driver \"{}\" instalado.", p.modelo);
    if reiniciar {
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
