use super::super::{
    BatteryStatus, Div, FONT_BODY, FONT_NUM, FontWeight, Hsla, LineIconName, Metrics,
    RingGaugeSpec, Snapshot, TextSpec, Theme, Tokens, band_rgba, bump_lift, bumped_pct_color,
    card_display, div, line_icon, logic, photo_band_rgba, px, ring_gauge, summary_figures_for,
    text_el, to_display,
};
use super::motion::{ease, slots};
use gpui::prelude::*;

fn names(status: &BatteryStatus, snap: &Snapshot) -> (String, String) {
    if let Some(card) = snap
        .photo_cards
        .as_ref()
        .and_then(|cards| cards.get(&status.id))
    {
        return (card.draft.brand.clone(), card.draft.name.clone());
    }
    let fields = card_display(status, snap.good, snap.warn);
    (fields.brand, fields.model)
}

fn detail(
    status: &BatteryStatus,
    snap: &Snapshot,
    m: Metrics,
    tokens: &'static Tokens,
    paired: bool,
) -> Div {
    let fields = card_display(status, snap.good, snap.warn);
    let (brand, model) = names(status, snap);
    let p = |v| px(m.s(v));
    let ink: Hsla = tokens.ink().into();
    let tone: Hsla = photo_band_rgba(fields.level, status, snap, tokens).into();
    let mut meta = vec![fields.link.as_str()];
    if fields.ident != fields.link && fields.ident != "—" {
        meta.push(&fields.ident);
    }
    if fields.live {
        meta.push(fields.power);
    }
    meta.push(if fields.live {
        "在线"
    } else {
        fields.chip.text
    });
    if !fields.live && fields.level.is_some() && fields.chip.text != "缓存" {
        meta.push("缓存");
    }
    let chip = || {
        div()
            .flex()
            .items_center()
            .rounded_full()
            .px(p(10.))
            .py(p(4.))
            .gap(p(6.))
    };
    let small = TextSpec::new(FONT_BODY, 14., FontWeight::MEDIUM).scaled(m);
    div()
        .w(p(324.))
        .flex()
        .flex_col()
        .items_center()
        .gap(p(10.))
        .px(p(7.))
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .justify_center()
                .gap(p(8.))
                .child(
                    text_el(
                        brand,
                        TextSpec::new(FONT_BODY, if paired { 23. } else { 28. }, FontWeight::BOLD)
                            .scaled(m),
                        ink,
                    )
                    .max_w(p(109.))
                    .truncate(),
                )
                .when(!model.is_empty(), |el| {
                    el.child(
                        chip()
                            .min_w(p(0.))
                            .bg(tokens.color("card-hi"))
                            .child(text_el(model, small, ink).max_w_full().truncate()),
                    )
                })
                .child(
                    chip()
                        .flex_none()
                        .bg(tone.opacity(0.14))
                        .child(div().size(p(8.)).rounded_full().bg(tone))
                        .child(text_el(
                            logic::percent(fields.level.map(f64::from)),
                            TextSpec::new(FONT_NUM, 14., FontWeight::BOLD).scaled(m),
                            tone,
                        )),
                ),
        )
        .child(
            text_el(
                meta.join(" · "),
                TextSpec::new(FONT_BODY, 13., FontWeight::NORMAL).scaled(m),
                tokens.ink2().into(),
            )
            .max_w_full()
            .truncate(),
        )
}

pub(super) fn render(
    visible: &[BatteryStatus],
    snap: &Snapshot,
    theme: &'static Theme,
    m: Metrics,
    tokens: &'static Tokens,
    position: f32,
) -> Div {
    let stats = summary_figures_for(visible);
    let lowest = visible
        .iter()
        .find(|s| stats.min.is_some() && logic::level_of(&to_display(s)).level == stats.min);
    let low_label = lowest.map_or_else(
        || "最低电量".to_owned(),
        |s| format!("最低电量 · {}", names(s, snap).0),
    );
    let p = |v| px(m.s(v));
    let ink: Hsla = tokens.ink().into();
    let muted: Hsla = tokens.ink2().into();
    let tone: Hsla = band_rgba(stats.avg_level(), snap, tokens).into();
    let track: Hsla = tokens.color("track").into();
    let bump_w = snap.refresh_fx.bump_weight();
    let num_color = bumped_pct_color(ink, tokens.accent().into(), bump_w);
    let label = |s: String, size| {
        text_el(
            s,
            TextSpec::new(FONT_BODY, size, FontWeight::NORMAL).scaled(m),
            muted,
        )
    };
    let num = |s: String, size| {
        text_el(
            s,
            TextSpec::new(FONT_NUM, size, FontWeight::EXTRA_BOLD).scaled(m),
            num_color,
        )
        .relative()
        .top(p(bump_lift(bump_w)))
    };
    let dot = |color: gpui::Rgba| div().flex_none().size(p(9.)).rounded_full().bg(color);
    let line = || {
        div()
            .absolute()
            .top(p(388.))
            .h(p(46.))
            .flex()
            .items_center()
            .gap(p(12.))
    };
    let mut row = div()
        .absolute()
        .top(p(0.))
        .left(p(0.))
        .w(p(816.))
        .h(p(555.))
        .child(
            line()
                .right(p(490.))
                .child(dot(tokens.color(if stats.online > 0 {
                    "good"
                } else {
                    "gray"
                })))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_start()
                        .child(num(format!("{} / {}", stats.online, stats.total), 19.))
                        .child(label("台设备在线".into(), 13.)),
                ),
        )
        .child(
            line()
                .left(p(490.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_end()
                        .child(num(stats.min_text(), 19.))
                        .child(label(low_label, 13.).max_w(p(145.)).truncate()),
                )
                .child(dot(band_rgba(stats.min.map(|v| v as f32), snap, tokens))),
        )
        .child(
            div()
                .absolute()
                .left(p(351.))
                .top(p(354.))
                .size(p(114.))
                .child(ring_gauge(
                    theme,
                    m,
                    stats.avg_level(),
                    tone,
                    track,
                    RingGaugeSpec {
                        size: 114.,
                        thickness: 8.6,
                        start_deg: -90.,
                        // A single arc with coincident endpoints degenerates; round caps close this gap.
                        sweep_deg: 359.9,
                        ..Default::default()
                    },
                ))
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .child(line_icon(LineIconName::Bolt, m.s(12.), tone))
                        .child(
                            div()
                                .relative()
                                .child(num(
                                    stats.avg.map_or_else(|| "--".into(), |v| v.to_string()),
                                    33.6,
                                ))
                                .child(
                                    div()
                                        .absolute()
                                        .right(p(-14.))
                                        .bottom(p(5.))
                                        .child(label("%".into(), 13.)),
                                ),
                        )
                        .child(label("总电量".into(), 11.)),
                ),
        );
    let count = slots(visible.len());
    let active = (position + 0.5).floor();
    let fraction = position - active;
    let mut info = div()
        .absolute()
        .top(p(484. + fraction * 15.))
        .left(p(0.))
        .w_full()
        .flex()
        .justify_center()
        .items_center()
        .opacity((1. - ease((fraction.abs() - 0.18) / 0.32)).clamp(0., 1.));
    for slot in 0..count {
        let index = (active as isize + slot as isize).rem_euclid(visible.len() as isize) as usize;
        if slot > 0 {
            info = info.child(div().w(px(1.)).h(p(60.)).bg(muted.opacity(0.2)));
        }
        info = info.child(detail(&visible[index], snap, m, tokens, count == 2));
    }
    row = row.child(info);
    row
}
