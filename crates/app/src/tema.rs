//! Aparência do app: tema claro com azul de destaque, cartões e etiquetas.

use eframe::egui::{self, Color32, CornerRadius, FontFamily, FontId, Margin, RichText, Stroke, TextStyle};

pub const ACENTO: Color32 = Color32::from_rgb(37, 99, 235);
pub const ACENTO_ESCURO: Color32 = Color32::from_rgb(29, 64, 175);
pub const ACENTO_CLARO: Color32 = Color32::from_rgb(219, 234, 254);
pub const FUNDO: Color32 = Color32::from_rgb(241, 245, 249);
pub const CARTAO: Color32 = Color32::WHITE;
pub const BORDA: Color32 = Color32::from_rgb(226, 232, 240);
pub const TEXTO: Color32 = Color32::from_rgb(15, 23, 42);
pub const TEXTO_FRACO: Color32 = Color32::from_rgb(100, 116, 139);
pub const VERDE: Color32 = Color32::from_rgb(22, 163, 74);
pub const VERDE_CLARO: Color32 = Color32::from_rgb(220, 252, 231);
pub const AMARELO: Color32 = Color32::from_rgb(180, 120, 0);
pub const AMARELO_CLARO: Color32 = Color32::from_rgb(254, 243, 199);
pub const VERMELHO: Color32 = Color32::from_rgb(220, 38, 38);
pub const VERMELHO_CLARO: Color32 = Color32::from_rgb(254, 226, 226);
pub const CINZA_CLARO: Color32 = Color32::from_rgb(241, 245, 249);

pub fn aplicar(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Light);
    ctx.all_styles_mut(|s| {
        s.text_styles = [
            (TextStyle::Heading, FontId::new(21.0, FontFamily::Proportional)),
            (TextStyle::Body, FontId::new(14.5, FontFamily::Proportional)),
            (TextStyle::Button, FontId::new(14.5, FontFamily::Proportional)),
            (TextStyle::Small, FontId::new(12.5, FontFamily::Proportional)),
            (TextStyle::Monospace, FontId::new(13.0, FontFamily::Monospace)),
        ]
        .into();
        s.spacing.item_spacing = egui::vec2(8.0, 7.0);
        s.spacing.button_padding = egui::vec2(12.0, 5.0);
        s.spacing.interact_size.y = 28.0;
        let v = &mut s.visuals;
        *v = egui::Visuals::light();
        v.panel_fill = FUNDO;
        v.window_fill = CARTAO;
        v.window_stroke = Stroke::new(1.0, BORDA);
        v.window_corner_radius = CornerRadius::same(12);
        v.override_text_color = None;
        v.faint_bg_color = Color32::from_rgb(248, 250, 252);
        v.extreme_bg_color = Color32::WHITE;
        v.selection.bg_fill = ACENTO_CLARO;
        v.selection.stroke = Stroke::new(1.5, ACENTO);
        v.hyperlink_color = ACENTO;
        v.striped = false;
        let r = CornerRadius::same(7);
        let w = &mut v.widgets;
        w.noninteractive.fg_stroke = Stroke::new(1.0, TEXTO);
        w.noninteractive.bg_stroke = Stroke::new(1.0, BORDA);
        w.noninteractive.corner_radius = r;
        w.inactive.weak_bg_fill = Color32::WHITE;
        w.inactive.bg_fill = Color32::WHITE;
        w.inactive.bg_stroke = Stroke::new(1.0, Color32::from_rgb(203, 213, 225));
        w.inactive.fg_stroke = Stroke::new(1.0, TEXTO);
        w.inactive.corner_radius = r;
        w.hovered.weak_bg_fill = Color32::from_rgb(239, 246, 255);
        w.hovered.bg_fill = Color32::from_rgb(239, 246, 255);
        w.hovered.bg_stroke = Stroke::new(1.0, ACENTO);
        w.hovered.fg_stroke = Stroke::new(1.0, ACENTO_ESCURO);
        w.hovered.corner_radius = r;
        w.active.weak_bg_fill = ACENTO_CLARO;
        w.active.bg_fill = ACENTO_CLARO;
        w.active.bg_stroke = Stroke::new(1.0, ACENTO_ESCURO);
        w.active.corner_radius = r;
        w.open.corner_radius = r;
    });
}

/// Cartão branco com borda, ocupando a largura disponível.
pub fn cartao<R>(ui: &mut egui::Ui, conteudo: impl FnOnce(&mut egui::Ui) -> R) -> egui::InnerResponse<R> {
    cartao_com(ui, BORDA, conteudo)
}

pub fn cartao_com<R>(ui: &mut egui::Ui, borda: Color32, conteudo: impl FnOnce(&mut egui::Ui) -> R) -> egui::InnerResponse<R> {
    egui::Frame::new()
        .fill(CARTAO)
        .stroke(Stroke::new(1.0, borda))
        .corner_radius(10)
        .inner_margin(Margin::same(14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            conteudo(ui)
        })
}

/// Etiqueta arredondada (assinatura, confiança, USB/rede...).
pub fn etiqueta(ui: &mut egui::Ui, texto: &str, cor: Color32, fundo: Color32) {
    egui::Frame::new().fill(fundo).corner_radius(10).inner_margin(Margin::symmetric(8, 2)).show(ui, |ui| {
        ui.label(RichText::new(texto).small().color(cor).strong());
    });
}

/// Botão principal (azul).
pub fn botao_principal(texto: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(texto.to_string()).color(Color32::WHITE).strong())
        .fill(ACENTO)
        .stroke(Stroke::NONE)
        .min_size(egui::vec2(0.0, 30.0))
}

/// Título de seção pequeno, em caixa alta.
pub fn secao(ui: &mut egui::Ui, texto: &str) {
    ui.add_space(6.0);
    ui.label(RichText::new(texto.to_uppercase()).small().strong().color(TEXTO_FRACO));
}

pub fn fraco(texto: impl Into<String>) -> RichText {
    RichText::new(texto.into()).color(TEXTO_FRACO)
}
