//! MyDriver: o app do técnico. Detecta a impressora, pergunta ao servidor
//! qual é o driver certo, baixa conferindo cada arquivo e instala.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod cliente;
mod consulta_ip;
mod detectar;
mod instalar;
mod tema;

use cliente::Config;
use detectar::{Impressora, Origem};
use eframe::egui::{self, Color32, Margin, RichText, Stroke};
use mydriver_atualizacao as atualizacao;
use mydriver_comum::{normalizar_fabricante, Aplicativo, Arch, Assinatura, Candidato, Motivo, PedidoBusca, RespostaBusca};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::Instant;
use tema::{etiqueta, fraco, ACENTO, ACENTO_CLARO, ACENTO_ESCURO, AMARELO, AMARELO_CLARO, BORDA, CINZA_CLARO, TEXTO, TEXTO_FRACO, VERDE, VERDE_CLARO, VERMELHO, VERMELHO_CLARO};

/// Linhas guardadas no "Andamento" (as antigas saem).
const LOG_MAX: usize = 400;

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
    TodosApps(Result<Vec<Aplicativo>, String>),
}

#[derive(PartialEq, Clone, Copy)]
enum Tela {
    Drivers,
    Aplicativos,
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

/// O que está rodando agora (download, instalação...), para o cartão de andamento.
struct Tarefa {
    titulo: String,
    inicio: Instant,
    etapa: Option<(String, Instant)>,
    progresso: Option<f32>,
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
    tarefa: Option<Tarefa>,
    /// Resultado da última tarefa (some quando começa outra).
    resultado: Option<(Result<String, String>, u64)>,
    aceitar_sem_assinatura: bool,
    ultima_instalada: Option<String>,
    log: Vec<String>,
    mostrar_log: bool,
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
    logo: Option<egui::TextureHandle>,
    tela: Tela,
    /// Todos os aplicativos da biblioteca (aba Aplicativos) e a marca escolhida.
    todos_apps: Option<Result<Vec<Aplicativo>, String>>,
    filtro_marca: Option<String>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
}

fn carregar_logo(ctx: &egui::Context) -> Option<egui::TextureHandle> {
    let i = eframe::icon_data::from_png_bytes(include_bytes!("../../../packaging/icone/mydriver-64.png")).ok()?;
    let img = egui::ColorImage::from_rgba_unmultiplied([i.width as usize, i.height as usize], &i.rgba);
    Some(ctx.load_texture("logo", img, egui::TextureOptions::LINEAR))
}

/// "Baixando x (10 de 200 KB)" / "30 de 120 MB" → fração concluída.
fn fracao(l: &str) -> Option<f32> {
    let l = l.trim_end_matches(')');
    let (resto, _unidade) = l.rsplit_once(' ')?;
    let (a, b) = resto.rsplit_once(" de ")?;
    let a: f32 = a.rsplit(['(', ' ']).next()?.parse().ok()?;
    let b: f32 = b.parse().ok()?;
    (b > 0.0).then(|| (a / b).clamp(0.0, 1.0))
}

fn duracao(d: std::time::Duration) -> String {
    let s = d.as_secs();
    if s < 60 {
        format!("{s} s")
    } else {
        format!("{} min {:02} s", s / 60, s % 60)
    }
}

impl App {
    fn new(cc: &eframe::CreationContext) -> App {
        atualizacao::limpar_antigo();
        tema::aplicar(&cc.egui_ctx);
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
            tarefa: None,
            resultado: None,
            aceitar_sem_assinatura: false,
            ultima_instalada: None,
            log: vec![],
            mostrar_log: false,
            nova_versao: None,
            atualizando: false,
            erro_atualizacao: None,
            apps: None,
            ip_texto: String::new(),
            consultando_ip: false,
            aviso_ip: None,
            ip_manual: None,
            logo: carregar_logo(&cc.egui_ctx),
            tela: Tela::Drivers,
            todos_apps: None,
            filtro_marca: None,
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

    /// Guarda uma linha no andamento. Progresso de download substitui a
    /// linha anterior em vez de empilhar centenas delas.
    fn registrar(&mut self, s: String) {
        let f = fracao(&s);
        if let Some(t) = &mut self.tarefa {
            if let Some(nome) = s.strip_prefix("▶ ") {
                t.etapa = Some((nome.trim_end_matches("...").to_string(), Instant::now()));
            } else if s.starts_with("✓ ") || s.starts_with("✗ ") {
                t.etapa = None;
            }
            if f.is_some() {
                t.progresso = f;
                if t.etapa.is_none() {
                    t.etapa = Some(("Baixando".into(), Instant::now()));
                }
            } else if s.contains("conferido") {
                t.progresso = None;
                t.etapa = None;
            }
        }
        if f.is_some() && self.log.last().is_some_and(|l| fracao(l).is_some()) {
            *self.log.last_mut().unwrap() = s;
        } else {
            self.log.push(s);
        }
        if self.log.len() > LOG_MAX {
            let sobra = self.log.len() - LOG_MAX;
            self.log.drain(..sobra);
        }
    }

    fn comecar(&mut self, titulo: String) {
        self.ocupado = true;
        self.resultado = None;
        self.registrar(format!("— {titulo}"));
        self.tarefa = Some(Tarefa { titulo, inicio: Instant::now(), etapa: None, progresso: None });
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
        self.comecar(format!("{} ({})", a.nome, a.fabricante));
        let cfg = self.cfg.clone();
        let t = self.tx.clone();
        let a = a.clone();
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
        let acao = if instalar_agora { "Instalando" } else { "Baixando" };
        self.comecar(format!("{acao} {}", c.modelo));
        let cfg = self.cfg.clone();
        let t = self.tx.clone();
        let c = c.clone();
        let ip = self.busca.as_ref().and_then(|b| b.ip.clone());
        // IDs do aparelho: o que casou com o driver primeiro, depois os outros.
        let mut ids: Vec<String> = c.hardware_id.iter().cloned().collect();
        for h in self.busca.iter().flat_map(|b| b.pedido.hardware_ids.iter()) {
            if !ids.iter().any(|x| x.eq_ignore_ascii_case(h)) {
                ids.push(h.clone());
            }
        }
        let aceitar = self.aceitar_sem_assinatura;
        self.registrar(format!("Pacote {}", &c.pacote_id[..12]));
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
                    classe: c.classe.as_deref(),
                    hardware_ids: if ip.is_some() { vec![] } else { ids },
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
                        .or_else(|| r.as_ref().ok().and_then(|x| x.fabricante_detectado.clone()))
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
                Msg::Log(s) => self.registrar(s),
                Msg::Fim(r) => {
                    self.ocupado = false;
                    let tempo = self.tarefa.take().map(|t| t.inicio.elapsed().as_secs()).unwrap_or(0);
                    match &r {
                        Ok(s) => {
                            if s.starts_with("Driver \"") {
                                self.ultima_instalada = s.split('"').nth(1).map(String::from);
                            }
                            self.registrar(format!("OK: {s}"));
                        }
                        Err(e) => {
                            self.registrar(format!("ERRO: {e}"));
                            self.mostrar_log = true;
                        }
                    }
                    self.resultado = Some((r, tempo));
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
                Msg::TodosApps(r) => self.todos_apps = Some(r),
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

    fn abrir_aplicativos(&mut self, marca: Option<String>) {
        self.tela = Tela::Aplicativos;
        if marca.is_some() {
            self.filtro_marca = marca;
        }
        if !matches!(self.todos_apps, Some(Ok(_))) {
            self.todos_apps = None;
            let cfg = self.cfg.clone();
            let t = self.tx.clone();
            std::thread::spawn(move || {
                let _ = t.send(Msg::TodosApps(cliente::aplicativos(&cfg, "")));
            });
        }
    }

    fn topo(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if let Some(l) = &self.logo {
                ui.add(egui::Image::new((l.id(), egui::vec2(34.0, 34.0))));
            }
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.label(RichText::new("MyDriver").size(19.0).strong().color(TEXTO));
                ui.label(RichText::new(format!("Drivers de impressora · v{}", atualizacao::versao_atual())).small().color(TEXTO_FRACO));
            });
            ui.add_space(24.0);
            for (tela, nome) in [(Tela::Drivers, "🖨  Drivers"), (Tela::Aplicativos, "📦  Aplicativos")] {
                let ativa = self.tela == tela;
                let txt = RichText::new(nome).strong().color(if ativa { ACENTO_ESCURO } else { TEXTO_FRACO });
                let b = egui::Button::new(txt).fill(if ativa { ACENTO_CLARO } else { Color32::TRANSPARENT }).stroke(Stroke::NONE);
                if ui.add(b).clicked() {
                    if tela == Tela::Aplicativos {
                        self.abrir_aplicativos(None);
                    } else {
                        self.tela = tela;
                    }
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("⚙  Configurações").clicked() {
                    self.mostrar_config = true;
                }
                if !self.cfg.servidor.is_empty() {
                    let (txt, cor) = match &self.teste_config {
                        Some(Err(_)) => ("●", VERMELHO),
                        _ => ("●", VERDE),
                    };
                    ui.label(RichText::new(self.cfg.base()).small().color(TEXTO_FRACO));
                    ui.label(RichText::new(txt).color(cor));
                }
            });
        });
    }

    fn faixa_atualizacao(&mut self, ui: &mut egui::Ui) {
        let Some(r) = self.nova_versao.clone() else { return };
        egui::Frame::new().fill(ACENTO).inner_margin(Margin::same(12)).corner_radius(10).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(format!("Nova versão {} disponível (você tem {})", r.versao, atualizacao::versao_atual()))
                        .color(Color32::WHITE)
                        .strong(),
                );
                match atualizacao::pode_atualizar_sozinho() {
                    Ok(()) => {
                        let txt = if self.atualizando { "Atualizando..." } else { "Atualizar agora" };
                        if ui.add_enabled(!self.atualizando, egui::Button::new(RichText::new(txt).strong())).clicked() {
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
            ui.colored_label(VERMELHO, format!("Atualização: {e}"));
        }
        ui.add_space(10.0);
    }

    fn janela_config(&mut self, ctx: &egui::Context) {
        let mut aberta = self.mostrar_config;
        egui::Window::new("Configurações").open(&mut aberta).collapsible(false).resizable(false).show(ctx, |ui| {
            ui.set_min_width(360.0);
            ui.label("Endereço do servidor MyDriver");
            ui.add(egui::TextEdit::singleline(&mut self.cfg.servidor).desired_width(f32::INFINITY))
                .on_hover_text("ex.: download.ilmar.com.br/mydriver (fora de casa) ou 192.168.0.69:8640 (rede local)");
            ui.label("Token de técnico");
            ui.add(egui::TextEdit::singleline(&mut self.cfg.token).password(true).desired_width(f32::INFINITY));
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if ui.add(tema::botao_principal("Salvar")).clicked() {
                    match self.cfg.salvar() {
                        Ok(()) => self.teste_config = Some(Ok("Salvo.".into())),
                        Err(e) => self.teste_config = Some(Err(e)),
                    }
                }
                if ui.button("Testar conexão").clicked() {
                    self.teste_config = None;
                    let cfg = self.cfg.clone();
                    let t = self.tx.clone();
                    std::thread::spawn(move || {
                        let _ = t.send(Msg::Teste(cliente::testar(&cfg)));
                    });
                }
            });
            match &self.teste_config {
                Some(Ok(s)) => {
                    ui.colored_label(VERDE, s);
                }
                Some(Err(e)) => {
                    ui.colored_label(VERMELHO, e);
                }
                None => {}
            }
            ui.separator();
            ui.horizontal(|ui| {
                ui.label(fraco(format!("MyDriver v{}", atualizacao::versao_atual())).small());
                if ui.small_button("Procurar atualização").clicked() {
                    self.erro_atualizacao = None;
                    let t = self.tx.clone();
                    std::thread::spawn(move || {
                        let _ = t.send(Msg::Versao(atualizacao::verificar()));
                    });
                }
            });
            if let Some(e) = &self.erro_atualizacao {
                ui.label(RichText::new(e).small());
            } else if self.nova_versao.is_none() {
                ui.label(fraco("Você está na última versão (ou ainda verificando).").small());
            }
        });
        self.mostrar_config = aberta;
    }

    fn lista_impressoras(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            tema::secao(ui, "Impressoras detectadas");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.detectando {
                    ui.spinner();
                } else if ui.small_button("⟳ Detectar").on_hover_text("Procurar de novo no USB e na rede").clicked() {
                    self.detectar();
                }
            });
        });
        if !self.detectando && self.impressoras.is_empty() {
            tema::cartao(ui, |ui| {
                ui.label(fraco("Nenhuma impressora detectada. Confira o cabo USB ou a rede, ou digite o IP ou o modelo abaixo."));
            });
        }
        let mut buscar: Option<(String, PedidoBusca, Option<String>)> = None;
        let titulo_atual = self.busca.as_ref().map(|b| b.titulo.clone());
        for imp in &self.impressoras {
            let selecionada = titulo_atual.as_deref() == Some(imp.nome.as_str());
            tema::cartao_com(ui, if selecionada { ACENTO } else { BORDA }, |ui| {
                ui.label(RichText::new(&imp.nome).strong().color(TEXTO));
                ui.horizontal_wrapped(|ui| {
                    match imp.origem {
                        Origem::Usb => etiqueta(ui, "USB", ACENTO_ESCURO, ACENTO_CLARO),
                        Origem::Rede => etiqueta(ui, &format!("Rede {}", imp.ip.as_deref().unwrap_or("")), ACENTO_ESCURO, ACENTO_CLARO),
                    }
                    if imp.sem_driver {
                        etiqueta(ui, "sem driver", AMARELO, AMARELO_CLARO);
                    }
                    if imp.ipp {
                        etiqueta(ui, "IPP", VERDE, VERDE_CLARO);
                    }
                });
                let r = if selecionada { ui.button("Procurar de novo") } else { ui.add(tema::botao_principal("Procurar driver")) };
                if r.clicked() {
                    buscar = Some((imp.nome.clone(), imp.pedido(detectar::arch_local()), imp.ip.clone()));
                }
            });
            ui.add_space(2.0);
        }
        for a in &self.avisos {
            ui.label(RichText::new(a).small().color(AMARELO));
        }

        ui.add_space(8.0);
        tema::secao(ui, "Impressora de rede / Wi‑Fi");
        tema::cartao(ui, |ui| {
            ui.label(fraco("Não apareceu? Digite o IP dela:").small());
            ui.horizontal(|ui| {
                let r = ui.add(egui::TextEdit::singleline(&mut self.ip_texto).hint_text("ex.: 192.168.0.50").desired_width(140.0));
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
                    ui.label(RichText::new(s).small().color(VERDE));
                }
                Some(Err(e)) => {
                    ui.label(RichText::new(e).small().color(AMARELO));
                }
                None => {}
            }
            ui.add(
                egui::Label::new(
                    fraco("A impressora precisa já estar no Wi‑Fi. Para colocá-la na rede pela 1ª vez, use o instalador da marca:").small(),
                )
                .wrap(),
            );
            if ui.link("📦 Abrir Aplicativos (instaladores das marcas)").clicked() {
                let marca = self.apps.as_ref().map(|a| a.marca.clone());
                self.abrir_aplicativos(marca);
            }
        });

        ui.add_space(8.0);
        tema::secao(ui, "Procurar pelo modelo");
        tema::cartao(ui, |ui| {
            ui.horizontal(|ui| {
                let r = ui.add(egui::TextEdit::singleline(&mut self.modelo_manual).hint_text("ex.: Epson L3250").desired_width(ui.available_width() - 90.0));
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if (ui.add(tema::botao_principal("Procurar")).clicked() || enter) && !self.modelo_manual.trim().is_empty() {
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
                    ui.label(fraco(format!("A instalação vai usar o IP {ip}")).small());
                    if ui.small_button("não usar").clicked() {
                        self.ip_manual = None;
                    }
                });
            }
        });

        if cfg!(windows) {
            ui.add_space(8.0);
            tema::secao(ui, "Ferramentas");
            if ui.button("🛠  Reparar spooler (fila travada)").clicked() && !self.ocupado {
                self.comecar("Reparando o spooler".into());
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

    /// Cartão do que está rodando agora, ou do resultado da última tarefa.
    fn andamento_atual(&mut self, ui: &mut egui::Ui) {
        if let Some(t) = &self.tarefa {
            tema::cartao_com(ui, ACENTO, |ui| {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new(&t.titulo).strong().color(TEXTO));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(fraco(duracao(t.inicio.elapsed())));
                    });
                });
                let etapa = match &t.etapa {
                    Some((nome, desde)) => format!("{nome}... ({})", duracao(desde.elapsed())),
                    None => self.log.last().cloned().unwrap_or_default(),
                };
                ui.add(egui::Label::new(fraco(etapa)).truncate());
                if let Some(p) = t.progresso {
                    ui.add(egui::ProgressBar::new(p).show_percentage().fill(ACENTO).desired_height(8.0));
                }
            });
            ui.add_space(10.0);
            return;
        }
        let Some((r, tempo)) = &self.resultado else { return };
        let (cor, fundo, icone, txt) = match r {
            Ok(s) => (VERDE, VERDE_CLARO, "✔", s.clone()),
            Err(e) => (VERMELHO, VERMELHO_CLARO, "✖", e.clone()),
        };
        let mut fechar = false;
        let mut teste = false;
        egui::Frame::new().fill(fundo).stroke(Stroke::new(1.0, cor)).corner_radius(10).inner_margin(Margin::same(12)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new(icone).size(18.0).color(cor));
                ui.add(egui::Label::new(RichText::new(txt).color(TEXTO)).wrap());
            });
            ui.horizontal(|ui| {
                if *tempo > 0 {
                    ui.label(fraco(format!("Levou {}", duracao(std::time::Duration::from_secs(*tempo)))).small());
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("Fechar").clicked() {
                        fechar = true;
                    }
                    if r.is_ok() && cfg!(windows) && self.ultima_instalada.is_some() && ui.small_button("Imprimir página de teste").clicked() {
                        teste = true;
                    }
                });
            });
        });
        ui.add_space(10.0);
        if fechar {
            self.resultado = None;
        }
        if teste {
            if let Some(n) = self.ultima_instalada.clone() {
                self.comecar("Página de teste".into());
                let t = self.tx.clone();
                std::thread::spawn(move || {
                    let _ = t.send(Msg::Fim(instalar::pagina_teste(&n).map(|_| "Página de teste enviada.".into())));
                });
            }
        }
    }

    fn resultados(&mut self, ui: &mut egui::Ui) {
        let Some(b) = &self.busca else {
            tema::cartao(ui, |ui| {
                ui.add_space(10.0);
                ui.vertical_centered(|ui| {
                    if let Some(l) = &self.logo {
                        ui.add(egui::Image::new((l.id(), egui::vec2(64.0, 64.0))));
                    }
                    ui.label(RichText::new("Bem-vindo ao MyDriver").size(20.0).strong().color(TEXTO));
                    ui.label(fraco("Escolha uma impressora à esquerda, digite o IP ou o modelo para procurar o driver na sua biblioteca."));
                });
                ui.add_space(10.0);
            });
            return;
        };
        ui.label(fraco("Drivers para").small());
        ui.add(egui::Label::new(RichText::new(&b.titulo).size(20.0).strong().color(TEXTO)).wrap());
        ui.add_space(4.0);
        if self.buscando {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(fraco("Procurando na biblioteca..."));
            });
            return;
        }
        let mut acao: Option<(Candidato, bool)> = None;
        let ocupado = self.ocupado;
        match &b.resposta {
            Err(e) => {
                tema::cartao_com(ui, VERMELHO, |ui| {
                    ui.colored_label(VERMELHO, e);
                });
            }
            Ok(r) if r.candidatos.is_empty() => {
                tema::cartao(ui, |ui| {
                    ui.label("Nenhum driver na biblioteca para este modelo.");
                    ui.label(fraco("O pedido foi registrado no servidor para você adicionar depois.").small());
                    if self.impressoras.iter().any(|i| i.nome == b.titulo && i.ipp) {
                        ui.add_space(4.0);
                        ui.label("Esta impressora aceita IPP: no Windows 10/11, adicione-a em Configurações > Impressoras e ela funciona sem driver do fabricante.");
                    }
                });
            }
            Ok(r) => {
                // Mesmo modelo e arquitetura em vários pacotes: mostra o melhor
                // (o servidor já manda em ordem) e guarda os outros.
                let mut grupos: Vec<(String, Vec<&Candidato>)> = vec![];
                for c in &r.candidatos {
                    let k = format!("{}|{}", c.modelo.to_lowercase(), c.arch.como_str());
                    match grupos.iter_mut().find(|g| g.0 == k) {
                        Some(g) => g.1.push(c),
                        None => grupos.push((k, vec![c])),
                    }
                }
                ui.label(fraco(format!("{} driver(s) encontrado(s), o mais indicado primeiro", grupos.len())).small());
                for (i, (_, g)) in grupos.iter().enumerate() {
                    let c = g[0];
                    tema::cartao_com(ui, if i == 0 { ACENTO } else { BORDA }, |ui| {
                        ui.horizontal(|ui| {
                            if i == 0 {
                                etiqueta(ui, "Recomendado", Color32::WHITE, ACENTO);
                            }
                            ui.add(egui::Label::new(RichText::new(&c.modelo).size(16.0).strong().color(TEXTO)).wrap());
                        });
                        ui.label(fraco(info_candidato(c)).small());
                        ui.horizontal_wrapped(|ui| {
                            let (txt, cor, fundo) = assinatura(c.assinatura);
                            etiqueta(ui, txt, cor, fundo);
                            etiqueta(ui, motivo(c.motivo), TEXTO_FRACO, CINZA_CLARO);
                            if !c.completo {
                                etiqueta(ui, "pacote incompleto", AMARELO, AMARELO_CLARO);
                            }
                        });
                        ui.add_space(2.0);
                        ui.horizontal(|ui| {
                            let rotulo = if cfg!(windows) { "⬇  Instalar" } else { "⬇  Baixar" };
                            if ui.add_enabled(!ocupado, tema::botao_principal(rotulo)).clicked() {
                                acao = Some((c.clone(), cfg!(windows)));
                            }
                            if cfg!(windows) && ui.add_enabled(!ocupado, egui::Button::new("Só baixar")).clicked() {
                                acao = Some((c.clone(), false));
                            }
                        });
                        if g.len() > 1 {
                            egui::CollapsingHeader::new(fraco(format!("Outras versões ({})", g.len() - 1)).small())
                                .id_salt(("outras", i))
                                .show(ui, |ui| {
                                    for o in &g[1..] {
                                        ui.horizontal_wrapped(|ui| {
                                            ui.label(RichText::new(info_versao(o)).small());
                                            let (txt, cor, fundo) = assinatura(o.assinatura);
                                            etiqueta(ui, txt, cor, fundo);
                                            let rotulo = if cfg!(windows) { "Instalar" } else { "Baixar" };
                                            if ui.add_enabled(!ocupado, egui::Button::new(rotulo).small()).clicked() {
                                                acao = Some(((*o).clone(), cfg!(windows)));
                                            }
                                        });
                                    }
                                });
                        }
                    });
                    ui.add_space(4.0);
                }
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
                ui.label(fraco(format!("Aplicativos: {e}")).small());
            }
            Some(Ok(v)) if v.is_empty() => {}
            Some(Ok(v)) => {
                ui.add_space(14.0);
                tema::secao(ui, &format!("Aplicativos {}", v[0].fabricante));
                ui.label(fraco("Utilitários da marca (scanner, configuração de rede...). O instalador abre normalmente, como se baixado do site do fabricante.").small());
                for a in v {
                    if let Some(abrir) = cartao_aplicativo(ui, a, self.ocupado) {
                        acao = Some((a.clone(), abrir));
                    }
                    ui.add_space(2.0);
                }
            }
        }
        if let Some((a, abrir)) = acao {
            self.baixar_aplicativo(&a, abrir);
        }
    }

    /// Aba Aplicativos: tudo que está na biblioteca, por marca.
    fn tela_aplicativos(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Aplicativos das marcas").size(20.0).strong().color(TEXTO));
        ui.label(fraco("Instaladores completos, utilitários de scanner e de configuração de rede/Wi‑Fi. O instalador abre como se baixado do site do fabricante."));
        ui.add_space(6.0);
        let v = match &self.todos_apps {
            None => {
                ui.spinner();
                return;
            }
            Some(Err(e)) => {
                ui.colored_label(VERMELHO, e);
                if ui.button("Tentar de novo").clicked() {
                    self.todos_apps = None;
                    self.abrir_aplicativos(None);
                }
                return;
            }
            Some(Ok(v)) if v.is_empty() => {
                tema::cartao(ui, |ui| {
                    ui.label(fraco("Nenhum aplicativo na biblioteca ainda. Envie pelo painel do servidor, seção Aplicativos."));
                });
                return;
            }
            Some(Ok(v)) => v.clone(),
        };
        let mut marcas: Vec<(String, String, usize)> = Vec::new();
        for a in &v {
            match marcas.iter_mut().find(|m| m.0 == a.fabricante_canon) {
                Some(m) => m.2 += 1,
                None => marcas.push((a.fabricante_canon.clone(), a.fabricante.clone(), 1)),
            }
        }
        let filtro = self.filtro_marca.as_deref().map(normalizar_fabricante).filter(|f| marcas.iter().any(|m| &m.0 == f));
        ui.horizontal_wrapped(|ui| {
            if ui.selectable_label(filtro.is_none(), format!("Todas ({})", v.len())).clicked() {
                self.filtro_marca = None;
            }
            for (canon, nome, n) in &marcas {
                if ui.selectable_label(filtro.as_deref() == Some(canon.as_str()), format!("{nome} ({n})")).clicked() {
                    self.filtro_marca = Some(canon.clone());
                }
            }
        });
        ui.add_space(6.0);
        let mut acao: Option<(Aplicativo, bool)> = None;
        let mut marca_atual = String::new();
        for a in v.iter().filter(|a| filtro.as_deref().is_none_or(|f| a.fabricante_canon == f)) {
            if a.fabricante_canon != marca_atual {
                marca_atual = a.fabricante_canon.clone();
                tema::secao(ui, &a.fabricante);
            }
            if let Some(abrir) = cartao_aplicativo(ui, a, self.ocupado) {
                acao = Some((a.clone(), abrir));
            }
            ui.add_space(2.0);
        }
        if let Some((a, abrir)) = acao {
            self.baixar_aplicativo(&a, abrir);
        }
    }

    fn painel_log(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let seta = if self.mostrar_log { "▾" } else { "▸" };
            if ui.add(egui::Button::new(RichText::new(format!("{seta}  Andamento detalhado")).strong()).frame(false)).clicked() {
                self.mostrar_log = !self.mostrar_log;
            }
            if !self.mostrar_log {
                if let Some(l) = self.log.last() {
                    ui.add(egui::Label::new(fraco(l).small()).truncate());
                }
            }
            if self.mostrar_log {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("Limpar").clicked() {
                        self.log.clear();
                    }
                });
            }
        });
        if !self.mostrar_log {
            return;
        }
        let altura = ui.text_style_height(&egui::TextStyle::Monospace);
        egui::ScrollArea::vertical().stick_to_bottom(true).auto_shrink([false, false]).show_rows(ui, altura, self.log.len(), |ui, faixa| {
            for l in &self.log[faixa] {
                let cor = if l.starts_with("ERRO") || l.starts_with("✗") {
                    VERMELHO
                } else if l.starts_with("OK") || l.starts_with("✓") {
                    VERDE
                } else if l.starts_with("Aviso") || l.starts_with("⚠") {
                    AMARELO
                } else {
                    TEXTO
                };
                ui.add(egui::Label::new(RichText::new(l).monospace().color(cor)).truncate());
            }
        });
    }
}

/// Cartão de um aplicativo. Devolve `Some(abrir)` quando um botão foi clicado.
fn cartao_aplicativo(ui: &mut egui::Ui, a: &Aplicativo, ocupado: bool) -> Option<bool> {
    let mut acao = None;
    tema::cartao(ui, |ui| {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.set_max_width((ui.available_width() - 230.0).max(160.0));
                ui.add(egui::Label::new(RichText::new(&a.nome).strong().color(TEXTO)).wrap());
                let mut info = vec![];
                if let Some(v) = &a.versao {
                    info.push(format!("versão {v}"));
                }
                info.push(format!("{:.0} MB", (a.tamanho as f64 / 1e6).max(0.1)));
                ui.label(fraco(info.join(" · ")).small());
                if let Some(d) = &a.descricao {
                    ui.add(egui::Label::new(RichText::new(d).small()).wrap());
                }
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if cfg!(windows) && ui.add_enabled(!ocupado, egui::Button::new("Só baixar")).clicked() {
                    acao = Some(false);
                }
                let rotulo = if cfg!(windows) { "Baixar e abrir" } else { "Baixar" };
                if ui.add_enabled(!ocupado, tema::botao_principal(rotulo)).clicked() {
                    acao = Some(cfg!(windows));
                }
            });
        });
    });
    acao
}

fn arch_rotulo(a: Arch) -> &'static str {
    match a {
        Arch::Amd64 => "64 bits",
        Arch::X86 => "32 bits",
        Arch::Arm64 => "ARM",
        Arch::Ia64 => "Itanium",
    }
}

fn info_versao(c: &Candidato) -> String {
    let mut v = vec![];
    if let Some(x) = &c.versao {
        v.push(format!("versão {x}"));
    }
    if let Some(d) = &c.data {
        v.push(d.clone());
    }
    if v.is_empty() {
        v.push("versão desconhecida".into());
    }
    v.join(" · ")
}

fn info_candidato(c: &Candidato) -> String {
    let mut v = vec![c.fabricante.clone(), arch_rotulo(c.arch).to_string(), info_versao(c)];
    if c.tamanho > 0 {
        v.push(format!("{:.0} MB", (c.tamanho as f64 / 1e6).max(1.0)));
    }
    v.join(" · ")
}

fn assinatura(a: Assinatura) -> (&'static str, Color32, Color32) {
    match a {
        Assinatura::Whql => ("✔ Microsoft (WHQL)", VERDE, VERDE_CLARO),
        Assinatura::Fabricante => ("✔ Assinado pelo fabricante", ACENTO_ESCURO, ACENTO_CLARO),
        Assinatura::Ilegivel => ("Assinatura não verificada", AMARELO, AMARELO_CLARO),
        Assinatura::Ausente => ("Sem assinatura", VERMELHO, VERMELHO_CLARO),
    }
}

fn motivo(m: Motivo) -> &'static str {
    match m {
        Motivo::HardwareId => "ID exato do aparelho",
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
        egui::Panel::top("topo")
            .frame(egui::Frame::new().fill(Color32::WHITE).inner_margin(Margin::symmetric(16, 10)).stroke(Stroke::new(1.0, BORDA)))
            .show(ui, |ui| self.topo(ui));
        egui::Panel::bottom("log")
            .frame(egui::Frame::new().fill(Color32::WHITE).inner_margin(Margin::symmetric(14, 6)).stroke(Stroke::new(1.0, BORDA)))
            .resizable(self.mostrar_log)
            .default_size(170.0)
            .show(ui, |ui| self.painel_log(ui));
        egui::Panel::left("impressoras")
            .frame(egui::Frame::new().fill(tema::FUNDO).inner_margin(Margin::symmetric(12, 8)).stroke(Stroke::new(1.0, BORDA)))
            .resizable(true)
            .default_size(330.0)
            .show(ui, |ui| {
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| self.lista_impressoras(ui));
            });
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(tema::FUNDO).inner_margin(Margin::symmetric(18, 14)))
            .show(ui, |ui| {
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    self.faixa_atualizacao(ui);
                    self.andamento_atual(ui);
                    match self.tela {
                        Tela::Drivers => self.resultados(ui),
                        Tela::Aplicativos => self.tela_aplicativos(ui),
                    }
                });
            });
        self.janela_config(&ctx);
        // Threads de trabalho não acordam a tela: confere as mensagens de tempos em tempos.
        let ms = if self.detectando || self.buscando || self.ocupado || self.atualizando || self.consultando_ip { 200 } else { 1000 };
        ctx.request_repaint_after(std::time::Duration::from_millis(ms));
    }
}

fn main() -> eframe::Result {
    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([1150.0, 760.0])
        .with_min_inner_size([760.0, 520.0])
        .with_title("MyDriver");
    if let Ok(i) = eframe::icon_data::from_png_bytes(include_bytes!("../../../packaging/icone/mydriver-256.png")) {
        viewport = viewport.with_icon(std::sync::Arc::new(i));
    }
    let opcoes = eframe::NativeOptions { viewport, ..Default::default() };
    eframe::run_native("MyDriver", opcoes, Box::new(|cc| Ok(Box::new(App::new(cc)))))
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn le_progresso() {
        assert_eq!(fracao("Baixando x64/E_ABC.DLL (512 de 2048 KB)"), Some(0.25));
        assert_eq!(fracao("30 de 120 MB"), Some(0.25));
        assert_eq!(fracao("Baixando EpsonScan (120 MB)..."), None);
        assert_eq!(fracao("▶ Adicionando o driver ao Windows..."), None);
        assert_eq!(fracao("0 de 0 KB"), None);
    }
}
