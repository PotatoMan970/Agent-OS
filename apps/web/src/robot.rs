//! Generated cartoon robot icons. Each agent stores slider values as JSON; the
//! SVG is drawn from those values, so every icon is unique and editable.

use std::f64::consts::PI;

use leptos::prelude::*;
use serde_json::{Value, json};

/// Slider definitions: (key, label, min, max). The backend clamps the same set.
pub const SLIDERS: &[(&str, &str, f64, f64)] = &[
    ("hue", "Body hue", 0.0, 360.0),
    ("accent", "Accent hue", 0.0, 360.0),
    ("spikes", "Spikes", 0.0, 14.0),
    ("spike_length", "Spike length", 10.0, 40.0),
    ("hex", "Hexagon", 0.0, 100.0),
    ("lumpy", "Lumpiness", 0.0, 100.0),
    ("tilt", "Tilt", -20.0, 20.0),
    ("eye_size", "Eye size", 12.0, 34.0),
    ("eye_gap", "Eye gap", 18.0, 52.0),
    ("eye_height", "Eye height", 28.0, 60.0),
    ("smile", "Smile", -30.0, 30.0),
];

fn rnd() -> f64 {
    js_sys::Math::random()
}

/// Browser-side random icon used by the Randomize button. The same ranges are
/// enforced on the server.
pub fn random_icon() -> Value {
    let family = (rnd() * 5.0).floor() as i32;
    let (spikes, spike_length, hex, lumpy) = match family {
        0 => (0.0, 20.0, 0.0, 2.0 + rnd() * 16.0),
        1 => (
            5.0 + rnd() * 8.0,
            18.0 + rnd() * 18.0,
            rnd() * 25.0,
            rnd() * 20.0,
        ),
        2 => (0.0, 20.0, 75.0 + rnd() * 25.0, rnd() * 20.0),
        3 => (rnd() * 3.0, 20.0, rnd() * 15.0, 60.0 + rnd() * 40.0),
        _ => (
            2.0 + rnd() * 7.0,
            14.0 + rnd() * 14.0,
            rnd() * 65.0,
            25.0 + rnd() * 50.0,
        ),
    };
    let hue = rnd() * 360.0;
    let accent = (hue + 45.0 + rnd() * 105.0) % 360.0;
    json!({
        "hue": hue.round(),
        "accent": accent.round(),
        "spikes": spikes.round(),
        "spike_length": spike_length.round(),
        "hex": hex.round(),
        "lumpy": lumpy.round(),
        "tilt": (rnd() * 24.0 - 12.0).round(),
        "eye_size": (17.0 + rnd() * 15.0).round(),
        "eye_gap": (22.0 + rnd() * 24.0).round(),
        "eye_height": (34.0 + rnd() * 20.0).round(),
        "smile": (5.0 + rnd() * 23.0).round(),
    })
}

#[derive(Clone, Copy)]
struct Params {
    hue: f64,
    accent: f64,
    spikes: f64,
    spike_length: f64,
    hex: f64,
    lumpy: f64,
    tilt: f64,
    eye_size: f64,
    eye_gap: f64,
    eye_height: f64,
    smile: f64,
}

impl Params {
    fn from_value(icon: &Value) -> Self {
        let get = |key: &str, fallback: f64| -> f64 {
            icon.get(key).and_then(Value::as_f64).unwrap_or(fallback)
        };
        Self {
            hue: get("hue", 250.0),
            accent: get("accent", 330.0),
            spikes: get("spikes", 0.0).clamp(0.0, 14.0),
            spike_length: get("spike_length", 24.0).clamp(10.0, 40.0),
            hex: get("hex", 0.0).clamp(0.0, 100.0),
            lumpy: get("lumpy", 0.0).clamp(0.0, 100.0),
            tilt: get("tilt", 0.0).clamp(-20.0, 20.0),
            eye_size: get("eye_size", 24.0).clamp(12.0, 34.0),
            eye_gap: get("eye_gap", 34.0).clamp(18.0, 52.0),
            eye_height: get("eye_height", 42.0).clamp(28.0, 60.0),
            smile: get("smile", 16.0).clamp(-30.0, 30.0),
        }
    }

    fn body_path(&self) -> String {
        let points = 96;
        let center = 60.0;
        let mut path = String::new();
        for index in 0..points {
            let theta = index as f64 / points as f64 * PI * 2.0;
            let hex_factor = self.hex / 100.0;
            let sector = PI / 3.0;
            let hex_radius = (PI / 6.0).cos() / ((theta % sector) - PI / 6.0).cos().abs().max(0.2);
            let mut radius = 36.0 * (1.0 - hex_factor + hex_factor * hex_radius);

            let spikes = self.spikes.round() as i32;
            if spikes > 0 {
                let wave = (spikes as f64 * theta).cos().max(0.0);
                radius += wave.powf(3.0) * (self.spike_length / 100.0) * 36.0;
            }

            let lumpy = self.lumpy / 100.0;
            if lumpy > 0.0 {
                let lobes = 0.55 * (3.0 * theta + 0.7).sin()
                    + 0.3 * (5.0 * theta + 2.1).sin()
                    + 0.15 * (2.0 * theta + 4.0).sin();
                radius += lumpy * 7.0 * lobes;
            }

            let x = center + radius * theta.cos();
            let y = center + radius * theta.sin();
            if index == 0 {
                path.push_str(&format!("M {x:.2} {y:.2}"));
            } else {
                path.push_str(&format!(" L {x:.2} {y:.2}"));
            }
        }
        path.push_str(" Z");
        path
    }
}

fn hsl(hue: f64, saturation: f64, lightness: f64) -> String {
    format!(
        "hsl({:.0} {:.0}% {:.0}%)",
        hue.rem_euclid(360.0),
        saturation,
        lightness
    )
}

fn eyeball(cx: f64, cy: f64, radius: f64, pdx: f64, pdy: f64) -> AnyView {
    let pupil_dx = pdx * radius * 0.22;
    let pupil_dy = pdy * radius * 0.22;
    let pupil_r = radius * 0.5;
    view! {
        <g>
            <circle class="bot-eye" cx=cx cy=cy r=radius fill="#ffffff" />
            <circle cx=cx + pupil_dx cy=cy + pupil_dy r=pupil_r fill="#15121f" />
            <circle cx=cx + pupil_dx - pupil_r * 0.32 cy=cy + pupil_dy - pupil_r * 0.34 r=pupil_r * 0.28 fill="#ffffff" />
        </g>
    }
    .into_any()
}

/// Draw one agent icon as an inline SVG. All colors and shapes come from the
/// stored slider values.
pub fn robot_svg(icon: &Value, class: &'static str) -> AnyView {
    let params = Params::from_value(icon);
    let body_fill = hsl(params.hue, 82.0, 58.0);
    let body_stroke = hsl(params.hue, 68.0, 28.0);
    let accent = hsl(params.accent, 88.0, 62.0);
    let accent_dark = hsl(params.accent, 70.0, 30.0);

    let eye_radius = params.eye_size * 0.36;
    let eye_y = 60.0 - (params.eye_height - 28.0) * 0.45;
    let eye_left = 60.0 - params.eye_gap / 2.0;
    let eye_right = 60.0 + params.eye_gap / 2.0;
    let glance = params.hue / 360.0 * PI * 2.0;
    let glance_y = params.accent / 360.0 * PI * 2.0;
    let pdx = glance.sin();
    let pdy = glance_y.cos();

    let cheek_x = params.eye_gap / 2.0 + 5.0;
    let cheek_y = eye_y + eye_radius + 9.0;
    let mouth_x1 = 60.0 - 10.0;
    let mouth_x2 = 60.0 + 10.0;
    let mouth_y = (eye_y + eye_radius + 15.0).min(80.0);
    let mouth_control = mouth_y + params.smile * 0.85;
    let mouth =
        format!("M {mouth_x1:.2} {mouth_y:.2} Q 60 {mouth_control:.2} {mouth_x2:.2} {mouth_y:.2}");
    let tilt = format!("rotate({:.1} 60 60)", params.tilt);

    view! {
        <svg class=class viewBox="0 0 120 120" role="img" aria-label="Cartoon agent avatar">
            <g transform=tilt>
                <path class="bot-body" d=params.body_path() fill=body_fill stroke=body_stroke.clone() stroke-width="3.2" stroke-linejoin="round" />
                <circle cx=60.0 - cheek_x cy=cheek_y r="5.2" fill=accent.clone() opacity="0.55" />
                <circle cx=60.0 + cheek_x cy=cheek_y r="5.2" fill=accent opacity="0.55" />
                {eyeball(eye_left, eye_y, eye_radius, pdx, pdy)}
                {eyeball(eye_right, eye_y, eye_radius, pdx, pdy)}
                <path d=mouth fill="none" stroke=body_stroke stroke-width="3.4" stroke-linecap="round" />
                <circle cx="60" cy="18" r="3.4" fill=accent_dark />
            </g>
        </svg>
    }
    .into_any()
}

fn set_slider(icon: RwSignal<Value>, key: &str, value: f64) {
    icon.update(|draft| {
        if let Some(object) = draft.as_object_mut() {
            object.insert(key.to_owned(), json!(value.round()));
        }
    });
}

/// One live slider bound to a field in the icon JSON.
pub fn icon_slider(
    label: &'static str,
    key: &'static str,
    min: f64,
    max: f64,
    icon: RwSignal<Value>,
) -> AnyView {
    view! {
        <label class="icon-slider">
            <span class="slider-label">
                <span>{label}</span>
                <span class="slider-value">
                    {move || format!("{:.0}", icon.get().get(key).and_then(Value::as_f64).unwrap_or(min))}
                </span>
            </span>
            <input
                type="range"
                min=min.to_string()
                max=max.to_string()
                step="1"
                prop:value=move || icon.get().get(key).and_then(Value::as_f64).unwrap_or(min).to_string()
                on:input=move |event| {
                    if let Ok(value) = event_target_value(&event).parse::<f64>() {
                        set_slider(icon, key, value);
                    }
                }
            />
        </label>
    }
    .into_any()
}
