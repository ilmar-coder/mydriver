//! MyDriver: o app do técnico. Detecta a impressora, pergunta ao servidor
//! qual é o driver certo, baixa conferindo cada arquivo e instala.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod cliente;
mod consulta_ip;
mod detectar;
mod instalar;

use cliente::Config;
use detectar::{Impressora, Origem};
use eframe::egui::{self, Color32, RichText};
use mydriver_atualizacao as atualizacao;
use mydriver_comum::{normalizar_fabricante, Aplicativo, Assinatura, Candidato, Motivo, PedidoBusca, RespostaBusca};
use std::sync::mpsc::{channel, Receiver, Sender};

enum Msg {
    Detectadas(Vec<Impressora>, Vec<String>),
    Resultado(String, PedidoBusca, Result<RespostaBusca, String>),
    Log(String),
    Fim(Result<String, String>),
    Teste(Result<String, String>),
    Versao(Result<Option<atualizacao::Release>, String>),
    Atualizado(Result<std::path::PathBuf, String>),
    Aplicativos(String, Result<Vec<Aplicativo>, String>),
    ConsultaIp(Result<Impressora, String>),
}

/// Aplicativos da marca da última busca.
struct Apps {
    marca: String,
    lista: Option<Result<Vec<Aplicativo>, String>>,
}

struct Busca {
    titulo: String,
    pedido: PedidoBusca,
    ip: Option<String>,
    resposta: Result<RespostaBusca, String>,
}

struct App {
    cfg: Config,
    mostrar_config: bool,
    teste_config: Option<Result<String, String>>,
    impressoras: Vec<Impressora>,
    avisos: Vec<String>,
    detectando: bool,
    modelo_manual: String,
    busca: Option<Busca>,
    buscando: bool,
    ocupado: bool,
    aceitar_sem_assinatura: bool,
    ultima_instalada: Option<String>,
    log: Vec<String>,
    nova_versao: Option<atualizacao::Release>,
    atualizando: bool,
    erro_atualizacao: Option<String>,
    apps: Option<Apps>,
    /// Campo "IP da impressora" (impressoras de rede/Wi-Fi que não se anunciam).
    ip_texto: String,
    consultando_ip: bool,
    aviso_ip: Option<Result<String, String>>,
    /// IP para a busca por modelo digitado (quando a impressora não disse o modelo).
    ip_manual: Option<String>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
}

impl App {
    fn new(cc: &eframe::CreationContext) -> App {
        atualizacao::limpar_antigo();
        cc.egui_ctx.set_zoom_factor(1.1);
        let (tx, rx) = channel();
        let cfg = Config::carregar();
        let mostrar_config = cfg.servidor.is_empty();
        let mut app = App {
            cfg,
            mostrar_config,
            teste_config: None,
            impressoras: vec![],
            avisos: vec![],
            detectando: false,
            modelo_manual: String::new(),
            busca: None,
            buscando: false,
            ocupado: false,
            aceitar_sem_assinatura: false,
            ultima_instalada: None,
            log: vec![],
            nova_versao: None,
            atualizando: false,
            erro_atualizacao: None,
            apps: None,
            ip_texto: String::new(),
            consultando_ip: false,
            aviso_ip: None,
            ip_manual: None,
            tx,
            rx,
        };
        let t = app.tx.clone();
        std::thread::spawn(move || {
            let _ = t.send(Msg::Versao(atualizacao::verificar()));
        });
        app.detectar();
        app
    }

    fn detectar(&mut self) {
        if self.detectando {
            return;
        }
        self.detectando = true;
        let t = self.tx.clone();
        std::thread::spawn(move || {
            let (v, a) = detectar::detectar();
            let _ = t.send(Msg::Detectadas(v, a));
        });
    }

    fn buscar(&mut self, titulo: String, pedido: PedidoBusca, ip: Option<String>) {
        self.buscando = true;
        self.busca = Some(Busca { titulo: titulo.clone(), pedido: pedido.clone(), ip, resposta: Ok(Default::default()) });
        let cfg = self.cfg.clone();
        let t = self.tx.clone();
        std::thread::spawn(move || {
            let r = cliente::buscar(&cfg, &pedido);
            if matches!(&r, Ok(x) if x.candidatos.is_empty()) {
                cliente::avisar_nao_encontrado(&cfg, &pedido);
            }
            let _ = t.send(Msg::Resultado(titulo, pedido, r));
        });
    }

    /// Busca os aplicativos da marca, se ainda não for a mesma da tela.
    fn buscar_aplicativos(&mut self, marca: &str) {
        let canon = normalizar_fabricante(marca);
        if canon.is_empty() || self.apps.as_ref().is_some_and(|a| normalizar_fabricante(&a.marca) == canon) {
            return;
        }
        self.apps = Some(Apps { marca: marca.to_string(), lista: None });
        let cfg = self.cfg.clone();
        let t = self.tx.clone();
        let m = marca.to_string();
        std::thread::spawn(move || {
            let r = cliente::aplicativos(&cfg, &m);
            let _ = t.send(Msg::Aplicativos(m, r));
        });
    }

    fn baixar_aplicativo(&mut self, a: &Aplicativo, abrir: bool) {
        self.ocupado = true;
        let cfg = self.cfg.clone();
        let t = self.tx.clone();
        let a = a.clone();
        self.log.push(format!("Aplicativo {} ({})", a.nome, a.fabricante));
        std::thread::spawn(move || {
            let log = |s: String| {
                let _ = t.send(Msg::Log(s));
            };
            let r = (|| {
                let caminho = cliente::baixar_aplicativo(&cfg, &a, &mut |s| log(s))?;
                if abrir {
                    instalar::abrir_programa(&caminho)?;
                    Ok(format!("Instalador de {} aberto. Siga as telas dele.", a.nome))
                } else {
                    instalar::abrir_pasta(caminho.parent().unwrap_or(&caminho));
                    Ok(format!("{} salvo em {}", a.nome, caminho.display()))
                }
            })();
            let _ = t.send(Msg::Fim(r));
        });
    }

    fn baixar(&mut self, c: &Candidato, instalar_agora: bool) {
        self.ocupado = true;
        let cfg = self.cfg.clone();
        let t = self.tx.clone();
        let c = c.clone();
        let ip = self.busca.as_ref().and_then(|b| b.ip.clone());
        let aceitar = self.aceitar_sem_assinatura;
        self.log.push(format!("{} — {}", c.modelo, &c.pacote_id[..12]));
        std::thread::spawn(move || {
            let log = |s: String| {
                let _ = t.send(Msg::Log(s));
            };
            let r = (|| {
                let m = cliente::manifesto(&cfg, &c.pacote_id)?;
                let pasta = cliente::baixar_pacote(&cfg, &m, &mut |s| log(s))?;
                if !instalar_agora {
                    instalar::abrir_pasta(&pasta);
                    return Ok(format!("Driver salvo em {}", pasta.display()));
                }
                let p = instalar::Pedido {
                    pasta: &pasta,
                    inf: &c.inf,
                    modelo: &c.modelo,
                    ip: ip.as_deref(),
                    aceitar_sem_assinatura: aceitar,
                };
                instalar::instalar(&p, &mut |s| log(s))
            })();
            let _ = t.send(Msg::Fim(r));
        });
    }

    fn receber(&mut self) {
        while let Ok(m) = self.rx.try_recv() {
            match m {
                Msg::Detectadas(v, a) => {
                    self.detectando = false;
                    self.impressoras = v;
                    self.avisos = a;
                }
                Msg::Resultado(titulo, pedido, r) => {
                    self.buscando = false;
                    // Marca: a detectada, a do driver encontrado ou a 1ª palavra digitada.
                    let marca = pedido
                        .fabricante
                        .clone()
                        .or_else(|| r.as_ref().ok().and_then(|x| x.candidatos.first()).map(|c| c.fabricante.clone()))
                        .or_else(|| pedido.modelo.as_deref().and_then(|m| m.split_whitespace().next()).map(String::from));
                    if let Some(m) = marca {
                        self.buscar_aplicativos(&m);
                    }
                    if let Some(b) = &mut self.busca {
                        if b.titulo == titulo && b.pedido.modelo == pedido.modelo {
                            b.resposta = r;
                        }
                    }
                }
                Msg::Log(s) => self.log.push(s),
                Msg::Fim(r) => {
                    self.ocupado = false;
                    match r {
                        Ok(s) => {
                            if s.starts_with("Driver \"") {
                                self.ultima_instalada = s.split('"').nth(1).map(String::from);
                            }
                            self.log.push(format!("OK: {s}"));
                        }
                        Err(e) => self.log.push(format!("ERRO: {e}")),
                    }
                }
                Msg::Aplicativos(marca, r) => {
                    if let Some(a) = &mut self.apps {
                        if a.marca == marca {
                            a.lista = Some(r);
                        }
                    }
                }
                Msg::ConsultaIp(r) => {
                    self.consultando_ip = false;
                    match r {
                        Ok(imp) => {
                            let ip = imp.ip.clone();
                            self.impressoras.retain(|i| i.ip != ip);
                            if imp.modelo.is_some() {
                                self.aviso_ip = Some(Ok(format!("{} encontrada em {}", imp.nome, ip.as_deref().unwrap_or(""))));
                                self.ip_manual = None;
                                let pedido = imp.pedido(detectar::arch_local());
                                let (titulo, ipb) = (imp.nome.clone(), imp.ip.clone());
                                self.impressoras.insert(0, imp);
                                self.buscar(titulo, pedido, ipb);
                            } else {
                                self.aviso_ip = Some(Err(format!(
                                    "A impressora em {} respondeu, mas não disse o modelo. Digite o modelo abaixo: a instalação usa esse IP.",
                                    ip.as_deref().unwrap_or("")
                                )));
                                self.ip_manual = ip;
                            }
                        }
                        Err(e) => self.aviso_ip = Some(Err(e)),
                    }
                }
                Msg::Teste(r) => self.teste_config = Some(r),
                Msg::Versao(r) => match r {
                    Ok(v) => self.nova_versao = v,
                    Err(e) => self.erro_atualizacao = Some(e),
                },
                Msg::Atualizado(r) => {
                    self.atualizando = false;
                    match r {
                        Ok(caminho) => atualizacao::reiniciar(&caminho),
                        Err(e) => self.erro_atualizacao = Some(e),
                    }
                }
            }
        }
    }

    fn faixa_atualizacao(&mut self, ui: &mut egui::Ui) {
        let Some(r) = self.nova_versao.clone() else { return };
        egui::Frame::new()
            .fill(Color32::from_rgb(30, 64, 120))
            .inner_margin(egui::Margin::same(10))
            .corner_radius(8)
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(format!("Nova versão {} disponível (você tem {})", r.versao, atualizacao::versao_atual()))
                            .color(Color32::WHITE)
                            .strong(),
                    );
                    match atualizacao::pode_atualizar_sozinho() {
                        Ok(()) => {
                            let txt = if self.atualizando { "Atualizando..." } else { "Atualizar agora" };
                            if ui.add_enabled(!self.atualizando, egui::Button::new(txt)).clicked() {
                                self.atualizando = true;
                                self.erro_atualizacao = None;
                                let t = self.tx.clone();
                                let r2 = r.clone();
                                std::thread::spawn(move || {
                                    let _ = t.send(Msg::Atualizado(atualizacao::atualizar_app(&r2, &mut |_, _| {})));
                                });
                            }
                        }
                        Err(_) => {
                            if let Some(cmd) = atualizacao::comando_rpm(&r) {
                                ui.label(RichText::new(format!("Atualize com: {cmd}")).color(Color32::WHITE).monospace());
                            }
                        }
                    }
                    if ui.button("O que mudou").clicked() {
                        instalar::abrir_url(&r.pagina);
                    }
                    if ui.button("Depois").clicked() {
                        self.nova_versao = None;
                    }
                });
            });
        if let Some(e) = &self.erro_atualizacao {
            ui.colored_label(Color32::from_rgb(220, 80, 80), format!("Atualização: {e}"));
        }
        ui.add_space(8.0);
    }

    fn janela_config(&mut self, ctx: &egui::Context) {
        let mut aberta = self.mostrar_config;
        egui::Window::new("Configurações").open(&mut aberta).collapsible(false).resizable(false).show(ctx, |ui| {
            ui.label("Endereço do servidor MyDriver");
            ui.text_edit_singleline(&mut self.cfg.servidor).on_hover_text("ex.: download.ilmar.com.br/mydriver (fora de casa) ou 192.168.0.69:8640 (rede local)");
            ui.label("Token de técnico");
            ui.add(egui::TextEdit::singleline(&mut self.cfg.token).password(true));
            ui.horizontal(|ui| {
                if ui.button("Testar conexão").clicked() {
                    self.teste_config = None;
                    let cfg = self.cfg.clone();
                    let t = self.tx.clone();
                    std::thread::spawn(move || {
                        let _ = t.send(Msg::Teste(cliente::testar(&cfg)));
                    });
                }
                if ui.button("Salvar").clicked() {
                    match self.cfg.salvar() {
                        Ok(()) => self.teste_config = Some(Ok("Salvo.".into())),
                        Err(e) => self.teste_config = Some(Err(e)),
                    }
                }
            });
            match &self.teste_config {
                Some(Ok(s)) => {
                    ui.colored_label(Color32::from_rgb(60, 170, 90), s);
                }
                Some(Err(e)) => {
                    ui.colored_label(Color32::from_rgb(220, 80, 80), e);
                }
                None => {}
            }
            ui.separator();
            ui.label(RichText::new(format!("MyDriver v{}", atualizacao::versao_atual())).small());
            if ui.small_button("Procurar atualização").clicked() {
                self.erro_atualizacao = None;
                let t = self.tx.clone();
                std::thread::spawn(move || {
                    let _ = t.send(Msg::Versao(atualizacao::verificar()));
                });
            }
            if let Some(e) = &self.erro_atualizacao {
                ui.label(RichText::new(e).small());
            } else if self.nova_versao.is_none() {
                ui.label(RichText::new("Você está na última versão (ou ainda verificando).").small());
            }
        });
        self.mostrar_config = aberta;
    }

    fn lista_impressoras(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.heading("Impressoras");
            let txt = if self.detectando { "Procurando..." } else { "Detectar de novo" };
            if ui.add_enabled(!self.detectando, egui::Button::new(txt)).clicked() {
                self.detectar();
            }
        });
        if self.detectando {
            ui.spinner();
        }
        if !self.detectando && self.impressoras.is_empty() {
            ui.label("Nenhuma impressora detectada. Confira o cabo USB ou a rede, ou digite o modelo abaixo.");
        }
        let mut buscar: Option<(String, PedidoBusca, Option<String>)> = None;
        for imp in &self.impressoras {
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new(&imp.nome).strong());
                let mut info = match imp.origem {
                    Origem::Usb => "USB".to_string(),
                    Origem::Rede => format!("Rede {}", imp.ip.as_deref().unwrap_or("")),
                };
                if imp.sem_driver {
                    info.push_str(" · sem driver");
                }
                if imp.ipp {
                    info.push_str(" · aceita IPP (driverless)");
                }
                ui.label(RichText::new(info).small());
                if ui.button("Procurar driver").clicked() {
                    buscar = Some((imp.nome.clone(), imp.pedido(detectar::arch_local()), imp.ip.clone()));
                }
            });
        }
        for a in &self.avisos {
            ui.label(RichText::new(a).small().color(Color32::from_rgb(200, 150, 40)));
        }
        ui.separator();
        ui.label("Impressora de rede ou Wi‑Fi que não apareceu? Digite o IP:");
        ui.horizontal(|ui| {
            let r = ui.add(egui::TextEdit::singleline(&mut self.ip_texto).hint_text("ex.: 192.168.0.50").desired_width(150.0));
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let txt = if self.consultando_ip { "Consultando..." } else { "Consultar" };
            if (ui.add_enabled(!self.consultando_ip, egui::Button::new(txt)).clicked() || enter) && !self.ip_texto.trim().is_empty() {
                self.consultando_ip = true;
                self.aviso_ip = None;
                let t = self.tx.clone();
                let ip = self.ip_texto.clone();
                std::thread::spawn(move || {
                    let _ = t.send(Msg::ConsultaIp(consulta_ip::consultar(&ip)));
                });
            }
        });
        match &self.aviso_ip {
            Some(Ok(s)) => {
                ui.label(RichText::new(s).small().color(Color32::from_rgb(60, 170, 90)));
            }
            Some(Err(e)) => {
                ui.label(RichText::new(e).small().color(Color32::from_rgb(200, 150, 40)));
            }
            None => {}
        }
        ui.label(
            RichText::new("A impressora precisa já estar no Wi‑Fi. Para colocá-la na rede pela 1ª vez, use o instalador da marca em Aplicativos.")
                .small(),
        );
        ui.separator();
        ui.label("Ou digite o modelo:");
        ui.horizontal(|ui| {
            let r = ui.text_edit_singleline(&mut self.modelo_manual);
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if (ui.button("Procurar").clicked() || enter) && !self.modelo_manual.trim().is_empty() {
                let m = self.modelo_manual.trim().to_string();
                let pedido = PedidoBusca {
                    modelo: Some(m.clone()),
                    arch: detectar::arch_local(),
                    limite: Some(15),
                    ..Default::default()
                };
                buscar = Some((m, pedido, self.ip_manual.clone()));
            }
        });
        if let Some(ip) = self.ip_manual.clone() {
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("A instalação vai usar o IP {ip}")).small());
                if ui.small_button("não usar").clicked() {
                    self.ip_manual = None;
                }
            });
        }
        ui.separator();
        if cfg!(windows) {
            if ui.button("Reparar spooler (fila travada)").clicked() {
                let t = self.tx.clone();
                std::thread::spawn(move || {
                    let _ = t.send(Msg::Fim(instalar::reparar_spooler()));
                });
            }
        }
        if let Some((t, p, ip)) = buscar {
            self.buscar(t, p, ip);
        }
    }

    fn resultados(&mut self, ui: &mut egui::Ui) {
        let Some(b) = &self.busca else {
            ui.heading("Bem-vindo ao MyDriver");
            ui.label("Escolha uma impressora à esquerda (ou digite o modelo) para procurar o driver na sua biblioteca.");
            return;
        };
        ui.heading(format!("Drivers para {}", b.titulo));
        if self.buscando {
            ui.spinner();
            return;
        }
        let mut acao: Option<(Candidato, bool)> = None;
        match &b.resposta {
            Err(e) => {
                ui.colored_label(Color32::from_rgb(220, 80, 80), e);
            }
            Ok(r) if r.candidatos.is_empty() => {
                ui.label("Nenhum driver na biblioteca para este modelo. O pedido foi registrado no servidor para você adicionar depois.");
                if self.impressoras.iter().any(|i| i.nome == b.titulo && i.ipp) {
                    ui.label("Esta impressora aceita IPP: no Windows 10/11, adicione-a em Configurações > Impressoras e ela funciona sem driver do fabricante.");
                }
            }
            Ok(r) => {
                egui::Grid::new("res").striped(true).num_columns(5).spacing([12.0, 6.0]).show(ui, |ui| {
                    ui.strong("Modelo");
                    ui.strong("Versão");
                    ui.strong("Assinatura");
                    ui.strong("Confiança");
                    ui.strong("");
                    ui.end_row();
                    for c in &r.candidatos {
                        ui.vertical(|ui| {
                            ui.label(&c.modelo);
                            ui.label(RichText::new(format!("{} · {}", c.fabricante, c.arch.como_str())).small());
                        });
                        ui.label(format!("{}\n{}", c.versao.as_deref().unwrap_or("-"), c.data.as_deref().unwrap_or("")));
                        let (txt, cor) = match c.assinatura {
                            Assinatura::Whql => ("Microsoft (WHQL)", Color32::from_rgb(60, 170, 90)),
                            Assinatura::Fabricante => ("Fabricante", Color32::from_rgb(90, 150, 220)),
                            Assinatura::Ilegivel => ("Não verificada", Color32::from_rgb(200, 150, 40)),
                            Assinatura::Ausente => ("Sem assinatura", Color32::from_rgb(220, 80, 80)),
                        };
                        ui.colored_label(cor, txt);
                        ui.label(motivo(c.motivo));
                        ui.horizontal(|ui| {
                            let rotulo = if cfg!(windows) { "Baixar e instalar" } else { "Baixar" };
                            if ui.add_enabled(!self.ocupado, egui::Button::new(rotulo)).clicked() {
                                acao = Some((c.clone(), cfg!(windows)));
                            }
                            if cfg!(windows) && ui.add_enabled(!self.ocupado, egui::Button::new("Só baixar")).clicked() {
                                acao = Some((c.clone(), false));
                            }
                        });
                        ui.end_row();
                    }
                });
                ui.add_space(6.0);
                ui.checkbox(&mut self.aceitar_sem_assinatura, "Aceitar driver sem assinatura válida");
            }
        }
        if let Some((c, inst)) = acao {
            self.baixar(&c, inst);
        }
        self.lista_aplicativos(ui);
    }

    fn lista_aplicativos(&mut self, ui: &mut egui::Ui) {
        let Some(apps) = &self.apps else { return };
        let mut acao: Option<(Aplicativo, bool)> = None;
        match &apps.lista {
            None => {
                ui.add_space(14.0);
                ui.spinner();
            }
            Some(Err(e)) => {
                ui.add_space(14.0);
                ui.label(RichText::new(format!("Aplicativos: {e}")).small());
            }
            Some(Ok(v)) if v.is_empty() => {}
            Some(Ok(v)) => {
                ui.add_space(14.0);
                ui.separator();
                ui.heading(format!("Aplicativos {}", v[0].fabricante));
                ui.label(RichText::new("Utilitários da marca (scanner, configuração de rede...). O instalador abre normalmente, como se baixado do site do fabricante.").small());
                ui.add_space(4.0);
                egui::Grid::new("apps").striped(true).num_columns(3).spacing([12.0, 6.0]).show(ui, |ui| {
                    for a in v {
                        ui.vertical(|ui| {
                            ui.label(RichText::new(&a.nome).strong());
                            if let Some(d) = &a.descricao {
                                ui.label(RichText::new(d).small());
                            }
                        });
                        ui.label(format!(
                            "{}\n{} MB",
                            a.versao.as_deref().unwrap_or("-"),
                            (a.tamanho as f64 / 1e6).max(0.1).round()
                        ));
                        ui.horizontal(|ui| {
                            let rotulo = if cfg!(windows) { "Baixar e abrir" } else { "Baixar" };
                            if ui.add_enabled(!self.ocupado, egui::Button::new(rotulo)).clicked() {
                                acao = Some((a.clone(), cfg!(windows)));
                            }
                            if cfg!(windows) && ui.add_enabled(!self.ocupado, egui::Button::new("Só baixar")).clicked() {
                                acao = Some((a.clone(), false));
                            }
                        });
                        ui.end_row();
                    }
                });
            }
        }
        if let Some((a, abrir)) = acao {
            self.baixar_aplicativo(&a, abrir);
        }
    }
}

fn motivo(m: Motivo) -> &'static str {
    match m {
        Motivo::HardwareId => "ID exato",
        Motivo::HardwareIdDerivado => "ID da rede",
        Motivo::NomeExato => "Mesmo modelo",
        Motivo::CompatibleId => "Compatível",
        Motivo::NomeParecido => "Modelo parecido",
        Motivo::Universal => "Universal",
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.receber();
        let ctx = ui.ctx().clone();
        egui::Panel::top("topo").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.heading("MyDriver");
                ui.label(RichText::new(format!("v{}", atualizacao::versao_atual())).small());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Configurações").clicked() {
                        self.mostrar_config = true;
                    }
                    if !self.cfg.servidor.is_empty() {
                        ui.label(RichText::new(self.cfg.base()).small());
                    }
                });
            });
        });
        egui::Panel::bottom("log").resizable(true).default_size(150.0).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.strong("Andamento");
                if self.ocupado {
                    ui.spinner();
                }
                if let Some(n) = self.ultima_instalada.clone() {
                    if cfg!(windows) && ui.button("Imprimir página de teste").clicked() {
                        let t = self.tx.clone();
                        std::thread::spawn(move || {
                            let _ = t.send(Msg::Fim(instalar::pagina_teste(&n).map(|_| "Página de teste enviada.".into())));
                        });
                    }
                }
                if ui.small_button("Limpar").clicked() {
                    self.log.clear();
                }
            });
            egui::ScrollArea::vertical().stick_to_bottom(true).auto_shrink([false, false]).show(ui, |ui| {
                for l in &self.log {
                    let cor = if l.starts_with("ERRO") {
                        Color32::from_rgb(220, 80, 80)
                    } else if l.starts_with("OK") {
                        Color32::from_rgb(60, 170, 90)
                    } else {
                        ui.visuals().text_color()
                    };
                    ui.label(RichText::new(l).monospace().color(cor));
                }
            });
        });
        egui::Panel::left("impressoras").resizable(true).default_size(320.0).show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| self.lista_impressoras(ui));
        });
        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                self.faixa_atualizacao(ui);
                self.resultados(ui);
            });
        });
        self.janela_config(&ctx);
        if self.detectando || self.buscando || self.ocupado || self.atualizando {
            ctx.request_repaint_after(std::time::Duration::from_millis(150));
        } else {
            ctx.request_repaint_after(std::time::Duration::from_millis(500));
        }
    }
}

fn main() -> eframe::Result {
    let opcoes = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1100.0, 720.0])
            .with_min_inner_size([640.0, 480.0])
            .with_title("MyDriver"),
        ..Default::default()
    };
    eframe::run_native("MyDriver", opcoes, Box::new(|cc| Ok(Box::new(App::new(cc)))))
}
