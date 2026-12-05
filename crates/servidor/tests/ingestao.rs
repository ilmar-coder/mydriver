//! Teste de ponta a ponta: um "instalador" .zip com um driver dentro de
//! outro .zip, mais lixo (manual, setup.exe); a ingestão tem que achar o
//! driver, guardar só os arquivos dele e a busca tem que encontrá-lo.

use mydriver_comum::{Arch, Motivo, PedidoBusca};
use mydriver_servidor::config::Config;
use mydriver_servidor::{busca, db, ingerir, Ambiente};
use std::io::Write;
use std::path::Path;

const INF: &str = r#"[Version]
Signature="$Windows NT$"
Class=Printer
ClassGuid={4D36E979-E325-11CE-BFC1-08002BE10318}
Provider=%MFG%
DriverVer=03/15/2024,2.1.0.7
CatalogFile=teste.cat

[Manufacturer]
%MFG%=Modelos,NTamd64,NTx86

[Modelos.NTamd64]
"EPSON L3150 Series" = L3150, USBPRINT\EPSONL3150_SERIES5F2A, WSDPRINT\EPSONL3150_SERIES5F2A
"EPSON L3110 Series" = L3110, USBPRINT\EPSONL3110_SERIES1B7C

[Modelos.NTx86]
"EPSON L3150 Series" = L3150, USBPRINT\EPSONL3150_SERIES5F2A

[SourceDisksNames]
1 = "Disco",,,

[SourceDisksFiles]
E_L3150.GPD = 1
eplib.dll = 1,bin

[Strings]
MFG="EPSON"
"#;

fn zip_de(arquivos: &[(&str, &[u8])]) -> Vec<u8> {
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut z = zip::ZipWriter::new(&mut buf);
        for (nome, dados) in arquivos {
            z.start_file(*nome, zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(dados).unwrap();
        }
        z.finish().unwrap();
    }
    buf.into_inner()
}

fn ambiente(dir: &Path) -> Ambiente {
    let mut cfg = Config::nova(dir.join("dados"));
    cfg.classes = vec!["Printer".into()];
    Ambiente::novo(cfg).unwrap()
}

#[test]
fn ingere_busca_e_deduplica() {
    let tmp = tempfile::tempdir().unwrap();
    let amb = ambiente(tmp.path());
    let mut conn = db::abrir(&amb.dirs.banco).unwrap();

    let cat = include_bytes!("fixtures/whql.cat");
    let driver = zip_de(&[
        ("driver/x64/epson.inf", INF.as_bytes()),
        // nomes com maiúsculas diferentes do INF (o Linux diferencia)
        ("driver/x64/e_l3150.gpd", b"*GPD conteudo"),
        ("driver/x64/BIN/EPLIB.DLL", b"MZ dll falsa"),
        ("driver/x64/teste.cat", cat),
        ("driver/x64/Manual.pdf", &[0u8; 5000]),
        ("driver/x64/foto.png", &[1u8; 3000]),
    ]);
    let instalador = zip_de(&[
        ("setup/drivers.zip", &driver),
        ("setup/setup.exe", b"MZ isto nao e instalador"),
        ("setup/leiame.txt", b"oi"),
    ]);
    let entrada = tmp.path().join("enviado");
    std::fs::create_dir_all(&entrada).unwrap();
    std::fs::write(entrada.join("Epson L3150 instalador.zip"), &instalador).unwrap();

    let mut log = Vec::new();
    let rel = ingerir::ingerir(&amb, &mut conn, &entrada, &ingerir::Opcoes::default(), &mut |l: &str| {
        log.push(l.to_string())
    })
    .unwrap();
    assert_eq!(rel.pacotes_novos, 1, "{log:#?}\n{rel:#?}");
    // L3150 (amd64 e x86) + L3110: dois modelos distintos
    assert_eq!(rel.modelos_novos, 2);

    // busca por texto: uma linha por modelo, arquiteturas juntas
    let t = db::buscar_texto(&conn, "L3150", 50).unwrap();
    assert_eq!(t.len(), 1, "{t:#?}");
    assert_eq!(t[0].arch, "amd64, x86");
    // catálogo: um fabricante, dois modelos
    let f = db::catalogo_fabricantes(&conn).unwrap();
    assert_eq!(f.len(), 1);
    assert_eq!(f[0].modelos, 2);
    assert_eq!(f[0].fabricante, "EPSON");
    let m = db::catalogo_modelos(&conn, &f[0].chave).unwrap();
    assert_eq!(m.iter().map(|x| x.modelo.as_str()).collect::<Vec<_>>(), ["EPSON L3110 Series", "EPSON L3150 Series"]);
    assert_eq!(rel.compactados_abertos, 2);
    assert_eq!(rel.pacotes_incompletos, 0, "{rel:#?}");

    // só INF + catálogo + 2 arquivos do driver; manual e foto descartados
    let st = db::estatisticas(&conn).unwrap();
    assert_eq!(st.arquivos, 4);
    let r = busca::buscar(
        &conn,
        &PedidoBusca { hardware_ids: vec!["USBPRINT\\EPSONL3150_SERIES5F2A".into()], arch: Some(Arch::Amd64), ..Default::default() },
    )
    .unwrap();
    assert_eq!(r.candidatos.len(), 1);
    let c = &r.candidatos[0];
    assert_eq!(c.motivo, Motivo::HardwareId);
    assert_eq!(c.modelo, "EPSON L3150 Series");
    assert_eq!(c.versao.as_deref(), Some("2.1.0.7"));
    assert_eq!(c.assinatura, mydriver_comum::Assinatura::Whql);

    let m = db::manifesto(&conn, &c.pacote_id).unwrap().unwrap();
    let nomes: Vec<&str> = m.arquivos.iter().map(|a| a.caminho.as_str()).collect();
    assert_eq!(nomes, vec!["BIN/EPLIB.DLL", "e_l3150.gpd", "epson.inf", "teste.cat"]);
    assert_eq!(mydriver_comum::id_pacote(&m.arquivos), m.id);
    for a in &m.arquivos {
        assert!(amb.dirs.blob(&a.sha256).exists());
    }

    // pela rede: só o Device ID 1284
    let r = busca::buscar(
        &conn,
        &PedidoBusca { device_id_1284: Some("MFG:EPSON;MDL:L3150 Series;CMD:ESCPL2,BDC;".into()), ..Default::default() },
    )
    .unwrap();
    assert_eq!(r.candidatos[0].motivo, Motivo::HardwareIdDerivado, "{:#?}", r.candidatos);

    // pelo nome digitado
    let r = busca::buscar(&conn, &PedidoBusca { modelo: Some("Epson L3110".into()), ..Default::default() }).unwrap();
    assert_eq!(r.candidatos[0].modelo, "EPSON L3110 Series");
    assert_eq!(r.candidatos[0].motivo, Motivo::NomeExato);

    // só o modelo, sem a marca
    let r = busca::buscar(&conn, &PedidoBusca { modelo: Some("l3110".into()), ..Default::default() }).unwrap();
    assert_eq!(r.candidatos[0].modelo, "EPSON L3110 Series", "{:#?}", r.candidatos);
    assert_eq!(r.candidatos[0].motivo, Motivo::NomeExato);
    assert_eq!(r.fabricante_detectado, None);

    // modelo vizinho não pode casar por engano
    let r = busca::buscar(&conn, &PedidoBusca { modelo: Some("Epson L3160".into()), ..Default::default() }).unwrap();
    assert!(r.candidatos.is_empty(), "{:#?}", r.candidatos);

    // mandar de novo não duplica nada
    let rel2 = ingerir::ingerir(&amb, &mut conn, &entrada, &ingerir::Opcoes::default(), &mut |_| {}).unwrap();
    assert_eq!(rel2.pacotes_novos, 0);
    assert_eq!(rel2.pacotes_duplicados, 1);
    assert_eq!(db::estatisticas(&conn).unwrap().arquivos, 4);

    // o pacote completo instala na arquitetura dos modelos, e reler os INFs guardados dá o mesmo
    let archs: String = conn.query_row("SELECT archs_ok FROM pacote", [], |r| r.get(0)).unwrap();
    assert!(!archs.is_empty());
    assert_eq!(ingerir::reavaliar_completude(&amb, &conn).unwrap(), (1, 1, 0));
    let depois: String = conn.query_row("SELECT archs_ok FROM pacote", [], |r| r.get(0)).unwrap();
    assert_eq!(archs, depois);

    // e a pasta de trabalho fica limpa
    assert_eq!(std::fs::read_dir(&amb.dirs.trabalho).unwrap().count(), 0);
}

#[test]
fn ignora_inf_que_nao_e_de_impressora() {
    let tmp = tempfile::tempdir().unwrap();
    let amb = ambiente(tmp.path());
    let mut conn = db::abrir(&amb.dirs.banco).unwrap();
    let d = tmp.path().join("rede");
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(
        d.join("net.inf"),
        "[Version]\nClass=Net\n[Manufacturer]\nIntel=I\n[I]\n\"Placa\"=x,PCI\\VEN_8086\n",
    )
    .unwrap();
    let rel = ingerir::ingerir(&amb, &mut conn, &d, &ingerir::Opcoes::default(), &mut |_| {}).unwrap();
    assert_eq!(rel.pacotes_novos, 0);
    assert_eq!(rel.infs_ignorados, 1);
}

/// .7z com senha (lista de arquivos cifrada): sem a senha certa avisa que é
/// protegido; com ela, acha o driver.
#[test]
fn compactado_com_senha() {
    let dir = tempfile::tempdir().unwrap();
    let amb = ambiente(dir.path());
    let Some(sete) = amb.ferramentas.sete_zip.clone() else {
        eprintln!("7-Zip não instalado; teste pulado");
        return;
    };
    let src = dir.path().join("src");
    std::fs::create_dir_all(src.join("bin")).unwrap();
    std::fs::write(src.join("e_l3150.inf"), INF).unwrap();
    std::fs::write(src.join("E_L3150.GPD"), b"gpd").unwrap();
    std::fs::write(src.join("bin/eplib.dll"), b"dll").unwrap();
    std::fs::write(src.join("teste.cat"), b"cat").unwrap();
    let arq = dir.path().join("Driver protegido.7z");
    let st = std::process::Command::new(&sete)
        .args(["a", "-pSegredo1", "-mhe=on", "-bd"])
        .arg(&arq)
        .arg(src.join("*"))
        .stdout(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(st.success());
    assert!(mydriver_servidor::extrair::criptografado(&sete, &arq));

    let mut conn = db::abrir(&amb.dirs.banco).unwrap();
    let rodar = |conn: &mut rusqlite::Connection, senhas: &[&str]| {
        let op = ingerir::Opcoes { senhas: senhas.iter().map(|s| s.to_string()).collect(), ..Default::default() };
        ingerir::ingerir(&amb, conn, &arq, &op, &mut |_| {}).map_err(|e| format!("{e:#}"))
    };
    let e = rodar(&mut conn, &[]).unwrap_err();
    assert!(e.contains("protegido por senha"), "{e}");
    let e = rodar(&mut conn, &["errada"]).unwrap_err();
    assert!(e.contains("nenhuma serviu"), "{e}");
    let rel = rodar(&mut conn, &["errada", "Segredo1"]).unwrap();
    assert_eq!(rel.pacotes_novos, 1);
}

#[test]
fn recusa_driver_sem_os_arquivos() {
    let tmp = tempfile::tempdir().unwrap();
    let amb = ambiente(tmp.path());
    let mut conn = db::abrir(&amb.dirs.banco).unwrap();
    let d = tmp.path().join("epson");
    std::fs::create_dir_all(&d).unwrap();
    // só o .inf e o .gpd: faltam o catálogo e a DLL
    std::fs::write(d.join("e_l3150.inf"), INF).unwrap();
    std::fs::write(d.join("E_L3150.GPD"), "gpd").unwrap();
    let rel = ingerir::ingerir(&amb, &mut conn, &d, &ingerir::Opcoes::default(), &mut |_| {}).unwrap();
    assert_eq!(rel.pacotes_novos, 0);
    assert_eq!(rel.pacotes_recusados, 1);
    assert!(rel.erros[0].contains("faltam 2 arquivo(s)"), "{:?}", rel.erros);
    assert_eq!(db::estatisticas(&conn).unwrap().pacotes, 0);
}
