//! 固定面板模板。所有位置均为逻辑像素，只有 1:1 缩放按物理像素定义。
use crate::{
    distribution::ColorSpace,
    gpu::DrtKind,
    model::{Action::*, *},
    renderer::Renderer,
};
use render2d::{Color, Rect};
use ui::desk::{Hit, Panel, gray};
type Ui<'a> = Panel<'a, Action>;
const fn r(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect::new(x, y, w, h)
}
pub struct Layout {
    pub size: [u32; 2],
    pub scale: f32,
    pub screen: Rect,
    pub image: Rect,
    pub viewport: Rect,
    pub split: f32,
    pub plots: Option<(Rect, Rect)>,
    pub hits: Vec<Hit<Action>>,
    pub max_scroll: f32,
    pub sidebar: f32,
    pub thumbs: Vec<(usize, Rect)>,
    pub strip: Rect,
}
fn text(ui: &mut Ui, x: f32, y: f32, w: f32, label: &str, size: f32, v: u8) {
    ui.label(r(x, y, w, 22.), label, size, 0., gray(v));
}
fn rule(ui: &mut Ui, x: f32, y: f32, w: f32) {
    ui.fill(r(x, y, w, 1.), 0., gray(56));
}
fn section(ui: &mut Ui, x: f32, y: f32, w: f32, title: &str) {
    rule(ui, x, y, w);
    text(ui, x, y + 12., w, title, 12., 160);
}
fn slider(ui: &mut Ui, m: &Model, rect: Rect, Control(k, label, v, range): Control, value: &str) {
    ui.slider(rect, label, Value(k), v, range, value);
    if range[0] < range[1] {
        ui.number(
            rect,
            Edit(k),
            m.edit
                .as_ref()
                .filter(|e| e.key == k)
                .map(|e| e.buffer.as_str()),
        );
    }
}
fn inspector(ui: &mut Ui, m: &Model, side: Rect) -> f32 {
    let screen = ui.clip;
    ui.clip = side;
    ui.fill(side, 0., gray(33));
    let x = side.x + 22.;
    let w = side.width - 44.;
    let mut y = side.y + 18. - m.scroll;
    text(ui, x, y, w, "Display transform", 17., 241);
    ui.label(
        r(x + w - 56., y, 56., 22.),
        if m.gpu.active_output_headroom() > 1. {
            "HDR"
        } else {
            "SDR"
        },
        11.,
        1.,
        ui.accent,
    );
    y += 36.;
    if m.compare {
        for (a, letter, k) in [(Left, "A", m.gpu.active_drt()), (Right, "B", m.right)] {
            ui.label(r(x, y, 20., 36.), letter, 14., 0., ui.accent);
            ui.select(r(x + 24., y, w - 24., 36.), k.label(), a);
            y += 43.;
        }
        ui.button(r(x, y, w * 0.5 - 3., 29.), "Swap", Swap, false);
        ui.button(
            r(x + w * 0.5 + 3., y, w * 0.5 - 3., 29.),
            "Center split",
            Center,
            false,
        );
        y += 44.;
    } else {
        ui.select(r(x, y, w, 38.), m.gpu.active_drt().label(), Left);
        y += 54.;
    }
    let k = m.gpu.active_drt();
    let group = if k.is_reference() {
        "Reference"
    } else if k == DrtKind::None {
        "Bypass"
    } else {
        "Research"
    };
    let details = format!(
        "{}    /    {}",
        group,
        k.shader_file().rsplit('/').next().unwrap_or("")
    );
    text(
        ui,
        x,
        y - 5.,
        if k.source_url().is_some() { w - 70. } else { w },
        &details,
        12.,
        159,
    );
    if k.source_url().is_some() {
        ui.button(r(x + w - 65., y - 6., 65., 24.), "Source", Source, false);
    }
    y += 33.;
    section(ui, x, y, w, "INPUT");
    y += 43.;
    slider(
        ui,
        m,
        r(x, y, w, 42.),
        Control(Knob::Exposure, "Exposure", m.ev, [-20., 20.]),
        &format!("{:+.2} EV", m.ev),
    );
    y += 58.;
    let controls = m.controls();
    if !controls.is_empty() {
        section(
            ui,
            x,
            y,
            w,
            if m.compare {
                "TONE MAPPING    /    A"
            } else {
                "TONE MAPPING"
            },
        );
        ui.button(r(x + w - 60., y + 10., 60., 26.), "Reset", Reset, false);
        y += 46.;
        for Control(a, s, v, range) in controls {
            let value = match a {
                Knob::Reach | Knob::Shadow | Knob::Highlight => format!("{v:.2} EV"),
                Knob::Start => format!("{v:.3}"),
                _ => format!("{v:.2}"),
            };
            slider(ui, m, r(x, y, w, 42.), Control(a, s, v, range), &value);
            y += 56.;
        }
        y += 3.;
    } else {
        section(ui, x, y, w, "TRANSFORM NOTES");
        y += 40.;
        let mut line = String::new();
        for word in k.description().split_whitespace() {
            if line.len() + word.len() > 36 {
                text(ui, x, y, w, &line, 12., 184);
                line.clear();
                y += 19.;
            }
            if !line.is_empty() {
                line.push(' ')
            }
            line.push_str(word);
        }
        text(ui, x, y, w, &line, 12., 184);
        y += 36.;
    }
    section(ui, x, y, w, "DISPLAY OUTPUT");
    y += 42.;
    let head = m.gpu.output_headroom();
    if m.display.maximum() > 1. {
        ui.button(r(x + w - 60., y - 33., 60., 26.), "Auto", Auto, m.automatic);
        slider(
            ui,
            m,
            r(x, y, w, 42.),
            Control(
                Knob::Headroom,
                "HDR headroom",
                head,
                [1., m.display.maximum()],
            ),
            &format!("{head:.2} ×"),
        );
        y += 53.;
    }
    let nit = |n: Option<f32>| n.map_or("—".into(), |v| format!("{v:.0} nit"));
    for (s, v) in [
        (
            "Surface",
            if m.display.hdr_surface {
                "Linear scRGB".into()
            } else {
                "sRGB".into()
            },
        ),
        ("Paper white", nit(m.display.sdr_white_nits)),
        ("Display peak", nit(m.display.max_nits)),
        (
            "Transform peak",
            format!("{:.2} ×", m.gpu.active_output_headroom()),
        ),
    ] {
        if v == "—" {
            continue;
        }
        text(ui, x, y, w, s, 13., 166);
        ui.label(r(x, y, w, 22.), &v, 13., 1., gray(225));
        y += 25.;
    }
    y += 15.;
    rule(ui, x, y, w);
    y += 10.;
    ui.toggle(
        r(x, y, w, 32.),
        "Highlight anomalies",
        Anomalies,
        m.anomalies,
    );
    y += 39.;
    if m.anomalies {
        for (i, (s, [a, b, c])) in [
            ("NaN", [255, 0, 255]),
            ("+Inf", [255, 255, 0]),
            ("-Inf", [0, 255, 255]),
            ("±Inf", [255, 89, 0]),
            ("< 0", [0, 64, 255]),
            ("> range", [255, 13, 0]),
        ]
        .into_iter()
        .enumerate()
        {
            let x = x + (i % 3) as f32 * w / 3.;
            let y = y + (i / 3) as f32 * 23.;
            ui.fill(r(x, y + 7., 8., 8.), 2., Color::srgb8(a, b, c, 255));
            text(ui, x + 14., y, 70., s, 12., 192);
        }
        y += 46.;
    }
    ui.button(
        r(x, y + 5., w, 30.),
        "Reset all parameters",
        ResetAll,
        false,
    );
    y += 42.;
    let total = y + m.scroll + 12. - side.y;
    let max = (total - side.height).max(0.);
    if max > 0. {
        let ratio = side.height / total;
        ui.fill(
            r(
                side.right() - 5.,
                side.y + m.scroll * ratio,
                3.,
                side.height * ratio,
            ),
            1.5,
            gray(91),
        );
    }
    ui.clip = screen;
    max
}
fn menu(ui: &mut Ui, m: &Model, side: Rect) {
    let Some(a) = m.menu else { return };
    ui.hit(ui.clip, Dismiss);
    if a == Signals {
        ui.fill(r(341., 48., 196., 82.), 7., gray(52));
        for (i, (s, a)) in [("Exposure ramp", Ramp), ("Color trajectories", Trajectory)]
            .into_iter()
            .enumerate()
        {
            ui.button(r(347., 54. + 36. * i as f32, 184., 34.), s, a, false);
        }
        return;
    }
    let x = side.x + 10.;
    let w = side.width - 20.;
    let h = ((side.height - 24.) / 16.).min(34.);
    let y = side.y + 9.;
    ui.fill(r(x - 5., y - 5., w + 10., h * 16. + 10.), 7., gray(65));
    let active = if a == Right {
        m.right
    } else {
        m.gpu.active_drt()
    };
    for (i, k) in DrtKind::RESEARCH
        .into_iter()
        .chain(DrtKind::REFERENCES)
        .chain([DrtKind::None])
        .enumerate()
    {
        let row = r(x, y + i as f32 * h, w, h);
        let a = Choose(k);
        ui.hit(row, a);
        ui.fill(
            row,
            0.,
            gray(if ui.hot == Some(a) {
                80
            } else if k == active {
                62
            } else {
                39
            }),
        );
        ui.label(
            r(x + 10., row.y, w - 64., h),
            k.label(),
            13.,
            0.,
            if k == active { ui.accent } else { gray(227) },
        );
        ui.label(
            r(x + w - 64., row.y, 54., h),
            if k.supports_hdr() { "HDR" } else { "SDR" },
            11.,
            1.,
            gray(155),
        );
    }
}
fn scopes(ui: &mut Ui, m: &Model, w: f32, y: f32, h: f32) -> (Rect, Rect) {
    let mid = (w * 0.53).round();
    rule(ui, 0., y, w);
    ui.fill(r(mid, y, 1., h), 0., gray(54));
    text(
        ui,
        20.,
        y + 10.,
        mid - 26.,
        if m.compare {
            "Neutral axis   /   A"
        } else {
            "Neutral axis"
        },
        14.,
        226,
    );
    if mid > 420. {
        ui.label(
            r(mid - 303., y + 10., 145., 22.),
            "Linear reference",
            12.,
            1.,
            ui.accent,
        );
    }
    ui.label(
        r(mid - 154., y + 10., 134., 22.),
        "EV relative to 18%",
        12.,
        1.,
        gray(158),
    );
    let graph = r(57., y + 48., mid - 88., h - 80.);
    for i in 0..=4 {
        let f = i as f32 / 4.;
        let gy = graph.bottom() - f * graph.height;
        ui.fill(
            r(graph.x, gy, graph.width, 1.),
            0.,
            Color::srgb8(200, 200, 200, 14),
        );
        ui.label(
            r(1., gy - 10., 46., 20.),
            &format!("{:.2}", m.gpu.active_output_headroom() * f),
            11.,
            1.,
            gray(151),
        );
    }
    for i in 0..=6 {
        let gx = graph.x + i as f32 / 6. * graph.width;
        ui.fill(
            r(gx, graph.y, 1., graph.height),
            0.,
            Color::srgb8(200, 200, 200, if i == 3 { 27 } else { 11 }),
        );
        ui.label(
            r(gx - 18., graph.bottom() + 3., 36., 22.),
            &format!("{}", 4 * i - 12),
            11.,
            0.5,
            gray(151),
        );
    }
    text(
        ui,
        mid + 18.,
        y + 10.,
        w - mid - 152.,
        if m.compare {
            "Distribution   /   A"
        } else {
            "Distribution"
        },
        14.,
        226,
    );
    for (i, c) in [ColorSpace::Srgb, ColorSpace::Oklab]
        .into_iter()
        .enumerate()
    {
        ui.button(
            r(w - 143. + i as f32 * 65., y + 8., 62., 26.),
            c.label(),
            Space(c),
            m.space == c,
        );
    }
    let cloud = r(mid + 6., y + 36., w - mid - 12., h - 60.);
    ui.hit(cloud, Rotate);
    ui.label(
        r(mid, y + h - 26., w - mid, 22.),
        &format!(
            "{} points    ·    {:.2}× white    ·    Drag to orbit",
            u64::from(m.gpu.width()) * u64::from(m.gpu.height()),
            m.gpu.active_output_headroom()
        ),
        11.,
        0.5,
        gray(147),
    );
    (graph, cloud)
}
/// 只读业务状态，生成同一帧的绘制列表与候选命中表。
pub fn build(
    renderer: &mut Renderer,
    m: &Model,
    size: [u32; 2],
    scale: f32,
    hot: Option<Action>,
) -> Layout {
    let w = size[0] as f32 / scale;
    let h = size[1] as f32 / scale;
    let screen = r(0., 0., w, h);
    let sidebar = w - 310.;
    let side = r(sidebar, 56., 310., h - 84.);
    let mut hits = vec![];
    renderer.draw.clear();
    renderer.text.begin_epoch(std::iter::empty());
    let ui = &mut Panel {
        draw: &mut renderer.draw,
        text: &mut renderer.text,
        clip: screen,
        scale,
        hits: &mut hits,
        hot,
        accent: Color::srgb8(132, 211, 196, 255),
    };
    ui.fill(r(0., 0., w, 56.), 0., gray(30));
    rule(ui, 0., 55., w);
    for (i, a) in [14., 26., 20.].into_iter().enumerate() {
        ui.fill(
            r(20. + 7. * i as f32, 28. - a / 2., 4., a),
            2.,
            if i == 1 { ui.accent } else { gray(228) },
        );
    }
    text(ui, 51., 16., 126., "DRT  /  Studio", 17., 239);
    for (x, width, s, a) in [
        (186., 70., "Open", Open),
        (262., 73., "Folder", Folder),
        (341., 86., "Signals  ∨", Signals),
    ] {
        ui.button(r(x, 12., width, 32.), s, a, m.menu == Some(a));
    }
    let tx = ((w - 189.) * 0.5).max(443.).min(sidebar - 206.);
    ui.button(r(tx, 12., 92., 32.), "Image", Image, !m.analysis);
    ui.button(r(tx + 95., 12., 94., 32.), "Analysis", Analysis, m.analysis);
    ui.button(
        r(sidebar + 22., 12., 116., 32.),
        "Compare  A/B",
        Compare,
        m.compare,
    );
    let hdr = m.display.hdr_surface;
    ui.label(
        r(w - 158., 12., 136., 32.),
        if hdr {
            "scRGB   /   FP16"
        } else {
            "sRGB   /   SDR"
        },
        12.,
        1.,
        gray(188),
    );
    ui.fill(r(0., h - 28., w, 28.), 0., gray(29));
    rule(ui, 0., h - 28., w);
    text(
        ui,
        18.,
        h - 25.,
        sidebar - 40.,
        &format!(
            "{:?}    /    {}      ·      {}",
            m.gpu.backend(),
            m.gpu.adapter_name(),
            if m.status.is_empty() {
                "Linear compositing   /   FP16"
            } else {
                &m.status
            }
        ),
        11.,
        if m.error { 240 } else { 157 },
    );
    ui.button(
        r(w - 155., h - 25., 139., 22.),
        "Reload shader   F5",
        Reload,
        false,
    );
    let max_scroll = inspector(ui, m, side);
    let strip_h = if m.strip && !m.files.is_empty() {
        94.
    } else {
        0.
    };
    let strip = r(0., h - 28. - strip_h, sidebar, strip_h);
    let mut thumbs = vec![];
    if strip_h > 0. {
        rule(ui, 0., strip.y, sidebar);
        let count = ((sidebar - 26.) / 130.) as usize;
        for i in 0..count {
            let id = i + m.first;
            let Some(file) = m.files.get(id) else { break };
            let slot = r(15. + 130. * i as f32, strip.y + 6., 124., 82.);
            ui.hit(slot, File(id));
            if Some(id) == m.index || hot == Some(File(id)) {
                ui.draw.canvas(screen).border(slot, 4., 1., ui.accent);
            }
            thumbs.push((id, r(slot.x + 4., slot.y + 3., 116., 56.)));
            ui.label(
                r(slot.x + 4., slot.y + 60., 116., 20.),
                &file.file_name().unwrap_or_default().to_string_lossy(),
                11.,
                0.5,
                gray(191),
            );
        }
    }
    let graph_h = if m.analysis {
        (h * 0.305).clamp(184., 390.)
    } else {
        0.
    };
    let bottom = strip.y - graph_h;
    let plots = m.analysis.then(|| scopes(ui, m, sidebar, bottom, graph_h));
    let viewport = r(0., 98., sidebar, bottom - 98.);
    ui.hit(viewport, Pan);
    let iw = m.gpu.width() as f32;
    let ih = m.gpu.height() as f32;
    let zoom = m
        .zoom
        .unwrap_or(((viewport.width - 56.) / iw).min((viewport.height - 40.) / ih) * scale);
    let sw = iw * zoom / scale;
    let sh = ih * zoom / scale;
    let snap = |v: f32| (v * scale).round() / scale;
    let image = r(
        snap(viewport.x + (viewport.width - sw) * 0.5 + m.pan.x),
        snap(viewport.y + (viewport.height - sh) * 0.5 + m.pan.y),
        sw,
        sh,
    );
    let shown = viewport.intersection(image).to_rect();
    let split = shown.x + shown.width * m.split;
    if m.compare && !shown.is_empty() {
        ui.clip = viewport;

        ui.fill(r(split - 1., shown.y, 2., shown.height), 0., gray(20));
        ui.fill(r(split, shown.y, 1., shown.height), 0., gray(255));
        ui.fill(r(split - 16., shown.y + 10., 32., 24.), 6., gray(39));
        ui.label(
            r(split - 16., shown.y + 10., 32., 24.),
            "‹  ›",
            16.,
            0.5,
            gray(241),
        );
        ui.drag_region(
            Split,
            r(split - 17., shown.y, 34., shown.height.max(34.)),
            shown,
            [0., 1.],
        );
        ui.clip = screen;
    }
    let mut left = 19.;
    if !m.files.is_empty() {
        for (label, a) in [("‹", Previous), ("›", Next), ("Strip", Strip)] {
            ui.button(r(left, 65., 36., 26.), label, a, a == Strip && m.strip);
            left += 40.;
        }
    }
    text(
        ui,
        left + if m.files.is_empty() { 0. } else { 8. },
        67.,
        sidebar - left - 240.,
        &format!("{}     /     {} × {}     ·     ACES AP0", m.source, iw, ih),
        13.,
        191,
    );
    ui.label(
        r(sidebar - 231., 66., 83., 24.),
        &format!("{:.1}%", zoom * 100.),
        12.,
        1.,
        gray(163),
    );
    ui.button(
        r(sidebar - 136., 65., 56., 26.),
        "Fit",
        Fit,
        m.zoom.is_none(),
    );
    ui.button(
        r(sidebar - 76., 65., 56., 26.),
        "1 : 1",
        Actual,
        m.zoom == Some(1.),
    );
    menu(ui, m, side);
    Layout {
        size,
        scale,
        screen,
        image,
        viewport,
        split,
        plots,
        hits,
        max_scroll,
        sidebar,
        thumbs,
        strip,
    }
}
