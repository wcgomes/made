//! Declarative SVG animation analyzer and frame serializer (SMIL + CSS `@keyframes`).
//!
//! Invoked strictly inside the isolated drawing process (`isolated_render/child.rs`)
//! under its memory, stack, and time limits. Static SVGs return `None` from
//! [`analyze`] with minimal scanning cost so they stay on the single-frame fast path.
//! Scripts are never executed and external references are never resolved.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;

use made_explorer::media::decode::RepeatCount;
#[cfg(test)]
use made_explorer::media::decode::{normalize_frame_delay_ms, DEFAULT_FRAME_DELAY_MS};
use roxmltree::{Document, Node, NodeId, ParsingOptions};

/// Maximum XML nodes accepted when parsing an untrusted SVG.
const MAX_XML_NODES: u32 = 200_000;
/// Maximum cycle duration sampled for one animation, in seconds.
const MAX_DURATION_S: f64 = 30.0;
/// Target sampling interval (20 FPS) for batch fallback.
#[cfg(test)]
const TARGET_STEP_S: f64 = 0.05;
/// Smallest delay returned for continuous streaming frame pacing (~30 FPS).
pub(crate) const STREAM_CONTINUOUS_STEP_S: f64 = 1.0 / 30.0;
/// Smallest positive duration treated as an active animation.
const MIN_DURATION_S: f64 = 1e-3;
/// Cap on `<style>` text parsed per document.
const MAX_STYLE_BYTES: usize = 256 * 1024;
/// Cap on parsed keyframes or animation entries.
const MAX_ANIMS: usize = 256;

/// Analyzed declarative animation plan for one SVG document.
pub(crate) struct AnimationPlan {
    source: String,
    duration_s: f64,
    repeat: RepeatCount,
    smil_anims: Vec<SmilAnim>,
    css_anims: Vec<CssAnim>,
    css_keyframe_ranges: Vec<(usize, usize)>,
}

impl AnimationPlan {
    pub(crate) fn repeat(&self) -> RepeatCount {
        self.repeat
    }

    pub(crate) fn duration_s(&self) -> f64 {
        self.duration_s
    }

    /// Computes `(time_s, delay_ms)` pairs covering the full cycle, up to
    /// `max_frames` (minimum 2). When the target 20 FPS step exceeds
    /// `max_frames`, samples are distributed evenly across `duration_s`.
    #[cfg(test)]
    pub(crate) fn sample_times(&self, max_frames: usize) -> Vec<(f64, u32)> {
        let cap = max_frames.max(1);
        if cap < 2 {
            return vec![(0.0, DEFAULT_FRAME_DELAY_MS)];
        }
        let ideal = (self.duration_s / TARGET_STEP_S).ceil() as usize;
        let count = ideal.clamp(2, cap);
        let step_s = self.duration_s / count as f64;
        let delay_ms = normalize_frame_delay_ms((step_s * 1000.0).round() as u32);
        (0..count).map(|i| (i as f64 * step_s, delay_ms)).collect()
    }

    /// Estimates how long to wait after rendering `time_s` before the next
    /// visible frame update. Discrete-only animations sleep until the exact
    /// next keyframe transition; continuous animations tick at
    /// `continuous_step_s` while changing and sleep across flat hold segments.
    pub(crate) fn next_change_delay_s(&self, time_s: f64, continuous_step_s: f64) -> f64 {
        let min_step = 0.016_f64;
        let max_wait = 1.0_f64;
        let mut next_edge = f64::INFINITY;
        let mut changing_now = false;

        for anim in &self.smil_anims {
            match anim.next_edge_s(time_s) {
                AnimPace::Continuous => {
                    changing_now = true;
                }
                AnimPace::HoldUntil(dt) => {
                    if dt > 1e-4 {
                        next_edge = next_edge.min(dt);
                    }
                }
            }
        }
        for anim in &self.css_anims {
            match anim.next_edge_s(time_s) {
                AnimPace::Continuous => {
                    changing_now = true;
                }
                AnimPace::HoldUntil(dt) => {
                    if dt > 1e-4 {
                        next_edge = next_edge.min(dt);
                    }
                }
            }
        }

        if changing_now {
            continuous_step_s.min(next_edge).clamp(min_step, max_wait)
        } else if next_edge.is_finite() {
            next_edge.clamp(min_step, max_wait)
        } else {
            max_wait
        }
    }

    /// Serializes the SVG source evaluated at `time_s` into `out` using an
    /// already-parsed `doc` matching `self.source`, stripping SMIL elements and
    /// `@keyframes` blocks while keeping namespaces, `<defs>`, text content,
    /// and static styling intact.
    pub(crate) fn render_at_doc(&self, doc: &Document<'_>, time_s: f64, out: &mut String) {
        let mut attr_overrides: HashMap<NodeId, BTreeMap<String, String>> = HashMap::new();
        let mut style_overrides: HashMap<NodeId, BTreeMap<String, String>> = HashMap::new();
        let mut transform_appends: HashMap<NodeId, Vec<String>> = HashMap::new();
        let mut transform_replaces: HashMap<NodeId, String> = HashMap::new();
        let mut motion_transforms: HashMap<NodeId, String> = HashMap::new();

        let id_map = collect_id_map(doc);

        for anim in &self.smil_anims {
            let Some(target) = resolve_smil_target(doc, anim, &id_map) else {
                continue;
            };
            let Some(val) = anim.eval(time_s) else {
                continue;
            };
            match &anim.kind {
                SmilKind::Attr { name } => {
                    if name == "transform" {
                        if anim.additive_sum {
                            transform_appends.entry(target).or_default().push(val);
                        } else {
                            transform_replaces.insert(target, val);
                        }
                    } else if is_style_property(name) {
                        style_overrides
                            .entry(target)
                            .or_default()
                            .insert(name.clone(), val);
                    } else {
                        attr_overrides
                            .entry(target)
                            .or_default()
                            .insert(name.clone(), val);
                    }
                }
                SmilKind::Transform { .. } => {
                    if anim.additive_sum {
                        transform_appends.entry(target).or_default().push(val);
                    } else {
                        transform_replaces.insert(target, val);
                    }
                }
                SmilKind::Motion { .. } => {
                    motion_transforms.insert(target, val);
                }
            }
        }

        for anim in &self.css_anims {
            let Some((props, origin)) = anim.eval(time_s) else {
                continue;
            };
            let node_id = anim.target;
            for (prop, val) in props {
                if prop == "transform" {
                    let tf = if let Some((ox, oy)) = origin {
                        format!(
                            "translate({ox:.3},{oy:.3}) {val} translate({:.3},{:.3})",
                            -ox, -oy
                        )
                    } else {
                        val
                    };
                    transform_replaces.insert(node_id, tf);
                } else {
                    style_overrides
                        .entry(node_id)
                        .or_default()
                        .insert(prop, val);
                }
            }
        }

        out.clear();
        if out.capacity() < self.source.len() + 256 {
            out.reserve(self.source.len() + 256 - out.capacity());
        }
        let style_ranges = &self.css_keyframe_ranges;
        for child in doc.root().children() {
            write_node(
                child,
                out,
                &attr_overrides,
                &style_overrides,
                &transform_replaces,
                &transform_appends,
                &motion_transforms,
                style_ranges,
            );
        }
    }

    /// Serializes the SVG source evaluated at `time_s`.
    #[cfg(test)]
    pub(crate) fn render_at(&self, time_s: f64) -> Option<String> {
        let doc = parse_xml(&self.source)?;
        let mut out = String::with_capacity(self.source.len() + 256);
        self.render_at_doc(&doc, time_s, &mut out);
        Some(out)
    }
}

/// Parses `source` with the same XML options used by [`analyze`].
pub(crate) fn parse_svg_doc(source: &str) -> Option<Document<'_>> {
    parse_xml(source)
}

enum AnimPace {
    Continuous,
    HoldUntil(f64),
}

/// Analyzes `source` for declarative SMIL or CSS animations. Returns `None` for
/// static SVGs, malformed XML, or SVGs whose markup exceeds node limits.
pub(crate) fn analyze(source: &str) -> Option<AnimationPlan> {
    // Fast-path byte scan: skip XML parsing completely for static SVGs.
    if !might_be_animated(source) {
        return None;
    }
    let doc = parse_xml(source)?;
    let root = doc.root_element();
    if root.tag_name().name() != "svg" {
        return None;
    }

    let id_map = collect_id_map(&doc);
    let smil_anims = collect_smil_anims(&doc, &id_map);
    let (css_anims, css_keyframe_ranges) = collect_css_anims(&doc, source);

    if smil_anims.is_empty() && css_anims.is_empty() {
        return None;
    }

    let (duration_s, repeat) = combine_timeline(&smil_anims, &css_anims)?;
    Some(AnimationPlan {
        source: source.to_owned(),
        duration_s,
        repeat,
        smil_anims,
        css_anims,
        css_keyframe_ranges,
    })
}

fn might_be_animated(source: &str) -> bool {
    source.contains("animate")
        || source.contains("<set")
        || source.contains("@keyframes")
        || source.contains("@-webkit-keyframes")
        || source.contains("animation")
}

fn parse_xml(source: &str) -> Option<Document<'_>> {
    let options = ParsingOptions {
        allow_dtd: true,
        nodes_limit: MAX_XML_NODES,
    };
    Document::parse_with_options(source, options).ok()
}

fn collect_id_map<'a>(doc: &'a Document<'a>) -> HashMap<&'a str, NodeId> {
    let mut map = HashMap::new();
    for node in doc.descendants() {
        if node.is_element() {
            if let Some(id) = node.attribute("id") {
                map.entry(id).or_insert(node.id());
            }
        }
    }
    map
}

fn is_smil_tag(name: &str) -> bool {
    matches!(
        name,
        "animate" | "animateTransform" | "animateMotion" | "set"
    )
}

fn is_style_property(name: &str) -> bool {
    matches!(
        name,
        "opacity"
            | "fill"
            | "stroke"
            | "fill-opacity"
            | "stroke-opacity"
            | "stroke-width"
            | "stroke-dashoffset"
            | "stroke-dasharray"
            | "stop-color"
            | "stop-opacity"
            | "visibility"
            | "display"
            | "color"
    )
}

// ── Timeline combining ──────────────────────────────────────────────────────

fn gcd_u64(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a
}

fn lcm_capped_ms(acc: u64, next: u64, cap: u64) -> u64 {
    if next == 0 {
        return acc;
    }
    let next = next.min(cap);
    if acc == 0 {
        return next;
    }
    let g = gcd_u64(acc, next);
    match (acc / g).checked_mul(next) {
        Some(v) if v <= cap => v,
        _ => cap,
    }
}

fn combine_timeline(smil: &[SmilAnim], css: &[CssAnim]) -> Option<(f64, RepeatCount)> {
    let max_ms = (MAX_DURATION_S * 1000.0) as u64;
    let mut any_infinite = false;
    let mut infinite_lcm_ms = 0_u64;
    let mut max_cycle = 0.0_f64;
    let mut max_finite_total = 0.0_f64;

    for a in smil {
        max_cycle = max_cycle.max(a.dur_s);
        match (a.repeat, a.repeat_dur_s) {
            (RepeatCount::Infinite, None) => {
                any_infinite = true;
                let ms = (a.dur_s * 1000.0).round().max(1.0) as u64;
                infinite_lcm_ms = lcm_capped_ms(infinite_lcm_ms, ms, max_ms);
            }
            (RepeatCount::Infinite, Some(rd)) => {
                max_finite_total = max_finite_total.max(a.begin_s.max(0.0) + rd);
            }
            (RepeatCount::Finite(n), None) => {
                max_finite_total =
                    max_finite_total.max(a.begin_s.max(0.0) + a.dur_s * f64::from(n));
            }
            (RepeatCount::Finite(n), Some(rd)) => {
                max_finite_total =
                    max_finite_total.max(a.begin_s.max(0.0) + (a.dur_s * f64::from(n)).min(rd));
            }
        }
    }
    for a in css {
        match a.repeat {
            RepeatCount::Infinite => {
                any_infinite = true;
                let cycle_s = match a.direction {
                    Direction::Alternate | Direction::AlternateReverse => a.dur_s * 2.0,
                    Direction::Normal | Direction::Reverse => a.dur_s,
                };
                max_cycle = max_cycle.max(cycle_s);
                let ms = (cycle_s * 1000.0).round().max(1.0) as u64;
                infinite_lcm_ms = lcm_capped_ms(infinite_lcm_ms, ms, max_ms);
            }
            RepeatCount::Finite(n) => {
                max_cycle = max_cycle.max(a.dur_s);
                max_finite_total =
                    max_finite_total.max(a.delay_s.max(0.0) + a.dur_s * f64::from(n));
            }
        }
    }

    let duration_s = if any_infinite {
        (infinite_lcm_ms as f64 / 1000.0).max(max_cycle)
    } else {
        max_finite_total.max(max_cycle)
    };
    if !duration_s.is_finite() || duration_s < MIN_DURATION_S {
        return None;
    }
    // All finite cycles are baked into the sampled [0, duration_s] span.
    let repeat = if any_infinite {
        RepeatCount::Infinite
    } else {
        RepeatCount::Finite(1)
    };
    Some((duration_s.min(MAX_DURATION_S), repeat))
}

// ── Timing & Easing ─────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy)]
struct CubicBezier {
    x1: f64,
    y1: f64,
    x2: f64,
    y2: f64,
}

impl CubicBezier {
    const EASE: Self = Self {
        x1: 0.25,
        y1: 0.1,
        x2: 0.25,
        y2: 1.0,
    };
    const EASE_IN: Self = Self {
        x1: 0.42,
        y1: 0.0,
        x2: 1.0,
        y2: 1.0,
    };
    const EASE_OUT: Self = Self {
        x1: 0.0,
        y1: 0.0,
        x2: 0.58,
        y2: 1.0,
    };
    const EASE_IN_OUT: Self = Self {
        x1: 0.42,
        y1: 0.0,
        x2: 0.58,
        y2: 1.0,
    };

    fn sample_x(self, t: f64) -> f64 {
        let u = 1.0 - t;
        3.0 * u * u * t * self.x1 + 3.0 * u * t * t * self.x2 + t * t * t
    }

    fn sample_y(self, t: f64) -> f64 {
        let u = 1.0 - t;
        3.0 * u * u * t * self.y1 + 3.0 * u * t * t * self.y2 + t * t * t
    }

    fn eval(self, x: f64) -> f64 {
        let x = x.clamp(0.0, 1.0);
        if x <= 0.0 {
            return 0.0;
        }
        if x >= 1.0 {
            return 1.0;
        }
        let mut lo = 0.0_f64;
        let mut hi = 1.0_f64;
        for _ in 0..16 {
            let mid = (lo + hi) * 0.5;
            if self.sample_x(mid) < x {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        self.sample_y((lo + hi) * 0.5).clamp(-0.5, 1.5)
    }
}

#[derive(Debug, Clone, Copy)]
enum TimingFn {
    Linear,
    Bezier(CubicBezier),
    Steps { count: usize, jump_start: bool },
}

impl TimingFn {
    fn eval(self, t: f64) -> f64 {
        let t = t.clamp(0.0, 1.0);
        match self {
            Self::Linear => t,
            Self::Bezier(b) => b.eval(t),
            Self::Steps { count, jump_start } => {
                let n = count.max(1) as f64;
                let stepped = if jump_start {
                    ((t * n).floor() + 1.0).min(n)
                } else {
                    (t * n).floor().min(n)
                };
                (stepped / n).clamp(0.0, 1.0)
            }
        }
    }
}

fn parse_time_s(raw: &str) -> Option<f64> {
    let s = raw.trim();
    if s.is_empty() || s.eq_ignore_ascii_case("indefinite") {
        return None;
    }
    let val = if let Some(ms) = s.strip_suffix("ms") {
        ms.trim().parse::<f64>().ok()? / 1000.0
    } else if let Some(sec) = s.strip_suffix('s') {
        sec.trim().parse::<f64>().ok()?
    } else if let Some(min) = s.strip_suffix("min") {
        min.trim().parse::<f64>().ok()? * 60.0
    } else if let Some(hr) = s.strip_suffix('h') {
        hr.trim().parse::<f64>().ok()? * 3600.0
    } else {
        s.parse::<f64>().ok()?
    };
    val.is_finite().then_some(val)
}

fn parse_repeat_count(raw: Option<&str>) -> RepeatCount {
    let Some(s) = raw.map(str::trim) else {
        return RepeatCount::Finite(1);
    };
    if s.eq_ignore_ascii_case("indefinite") || s.eq_ignore_ascii_case("infinite") {
        return RepeatCount::Infinite;
    }
    match s.parse::<f64>() {
        Ok(n) if n.is_finite() && n > 0.0 => RepeatCount::Finite(n.ceil().min(10_000.0) as u32),
        _ => RepeatCount::Finite(1),
    }
}

// ── Value parsing & interpolation ───────────────────────────────────────────

#[derive(Debug, Clone)]
enum AnimValue {
    Number(f64, String),
    Color([f64; 4]),
    NumberList(Vec<f64>),
    Path(Vec<PathCmd>),
    Discrete(String),
}

#[derive(Debug, Clone)]
struct PathCmd {
    cmd: char,
    nums: Vec<f64>,
}

fn parse_number_unit(raw: &str) -> Option<(f64, String)> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    let mut end = 0;
    for (idx, ch) in s.char_indices() {
        if ch.is_ascii_digit() || matches!(ch, '+' | '-' | '.' | 'e' | 'E') {
            end = idx + ch.len_utf8();
        } else {
            break;
        }
    }
    if end == 0 {
        return None;
    }
    let num = s[..end].parse::<f64>().ok()?;
    if !num.is_finite() {
        return None;
    }
    let unit = s[end..].trim().to_owned();
    Some((num, unit))
}

fn parse_color(raw: &str) -> Option<[f64; 4]> {
    let s = raw.trim();
    if let Some(hex) = s.strip_prefix('#') {
        return match hex.len() {
            3 => {
                let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
                let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
                let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
                Some([f64::from(r), f64::from(g), f64::from(b), 1.0])
            }
            6 => {
                let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
                Some([f64::from(r), f64::from(g), f64::from(b), 1.0])
            }
            8 => {
                let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
                let a = u8::from_str_radix(&hex[6..8], 16).ok()?;
                Some([
                    f64::from(r),
                    f64::from(g),
                    f64::from(b),
                    f64::from(a) / 255.0,
                ])
            }
            _ => None,
        };
    }
    let lower = s.to_ascii_lowercase();
    if let Some(inner) = lower
        .strip_prefix("rgb(")
        .or_else(|| lower.strip_prefix("rgba("))
        .and_then(|v| v.strip_suffix(')'))
    {
        let parts: Vec<&str> = inner
            .split(|c: char| c == ',' || c.is_whitespace() || c == '/')
            .filter(|p| !p.is_empty())
            .collect();
        if parts.len() >= 3 {
            let chan = |p: &str| -> Option<f64> {
                if let Some(pct) = p.strip_suffix('%') {
                    Some((pct.parse::<f64>().ok()? * 2.55).clamp(0.0, 255.0))
                } else {
                    Some(p.parse::<f64>().ok()?.clamp(0.0, 255.0))
                }
            };
            let a = if let Some(ap) = parts.get(3) {
                if let Some(pct) = ap.strip_suffix('%') {
                    (pct.parse::<f64>().ok()? / 100.0).clamp(0.0, 1.0)
                } else {
                    ap.parse::<f64>().ok()?.clamp(0.0, 1.0)
                }
            } else {
                1.0
            };
            return Some([chan(parts[0])?, chan(parts[1])?, chan(parts[2])?, a]);
        }
    }
    let rgb = match lower.as_str() {
        "black" => [0, 0, 0],
        "white" => [255, 255, 255],
        "red" => [255, 0, 0],
        "green" => [0, 128, 0],
        "lime" => [0, 255, 0],
        "blue" => [0, 0, 255],
        "yellow" => [255, 255, 0],
        "cyan" | "aqua" => [0, 255, 255],
        "magenta" | "fuchsia" => [255, 0, 255],
        "orange" => [255, 165, 0],
        "purple" => [128, 0, 128],
        "gray" | "grey" => [128, 128, 128],
        "transparent" => return Some([0.0, 0.0, 0.0, 0.0]),
        _ => return None,
    };
    Some([f64::from(rgb[0]), f64::from(rgb[1]), f64::from(rgb[2]), 1.0])
}

fn parse_numbers(raw: &str) -> Vec<f64> {
    let mut out = Vec::new();
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b',') {
            i += 1;
        }
        let start = i;
        if i < bytes.len() && matches!(bytes[i], b'+' | b'-') {
            i += 1;
        }
        let mut seen_dot = false;
        let mut seen_digit = false;
        while i < bytes.len() {
            match bytes[i] {
                b'0'..=b'9' => {
                    seen_digit = true;
                    i += 1;
                }
                b'.' if !seen_dot => {
                    seen_dot = true;
                    i += 1;
                }
                b'e' | b'E' if seen_digit => {
                    i += 1;
                    if i < bytes.len() && matches!(bytes[i], b'+' | b'-') {
                        i += 1;
                    }
                }
                _ => break,
            }
        }
        if seen_digit {
            if let Ok(val) = raw[start..i].parse::<f64>() {
                if val.is_finite() {
                    out.push(val);
                }
            }
        } else if i == start {
            i += 1;
        }
    }
    out
}

fn parse_path_cmds(raw: &str) -> Option<Vec<PathCmd>> {
    let mut cmds = Vec::new();
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b',') {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let ch = bytes[i] as char;
        if !matches!(
            ch,
            'M' | 'm'
                | 'L'
                | 'l'
                | 'H'
                | 'h'
                | 'V'
                | 'v'
                | 'C'
                | 'c'
                | 'S'
                | 's'
                | 'Q'
                | 'q'
                | 'T'
                | 't'
                | 'A'
                | 'a'
                | 'Z'
                | 'z'
        ) {
            return None;
        }
        i += 1;
        let start = i;
        while i < bytes.len() && !bytes[i].is_ascii_alphabetic() {
            i += 1;
        }
        // Keep scientific notation exponents inside the number slice.
        while i < bytes.len()
            && matches!(bytes[i], b'e' | b'E')
            && i > start
            && (bytes[i - 1].is_ascii_digit() || bytes[i - 1] == b'.')
        {
            i += 1;
            if i < bytes.len() && matches!(bytes[i], b'+' | b'-') {
                i += 1;
            }
            while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                i += 1;
            }
        }
        let nums = parse_numbers(&raw[start..i]);
        cmds.push(PathCmd { cmd: ch, nums });
    }
    (!cmds.is_empty()).then_some(cmds)
}

fn parse_anim_value(attr: &str, raw: &str) -> AnimValue {
    let s = raw.trim();
    if attr == "d" {
        if let Some(cmds) = parse_path_cmds(s) {
            return AnimValue::Path(cmds);
        }
        return AnimValue::Discrete(s.to_owned());
    }
    if matches!(attr, "fill" | "stroke" | "stop-color" | "color") {
        if let Some(c) = parse_color(s) {
            return AnimValue::Color(c);
        }
        return AnimValue::Discrete(s.to_owned());
    }
    if matches!(attr, "stroke-dasharray" | "viewBox" | "points") {
        let nums = parse_numbers(s);
        if !nums.is_empty() {
            return AnimValue::NumberList(nums);
        }
        return AnimValue::Discrete(s.to_owned());
    }
    if let Some((num, unit)) = parse_number_unit(s) {
        return AnimValue::Number(num, unit);
    }
    if let Some(c) = parse_color(s) {
        return AnimValue::Color(c);
    }
    AnimValue::Discrete(s.to_owned())
}

fn format_color(c: [f64; 4]) -> String {
    let r = c[0].round().clamp(0.0, 255.0) as u8;
    let g = c[1].round().clamp(0.0, 255.0) as u8;
    let b = c[2].round().clamp(0.0, 255.0) as u8;
    let a = c[3].clamp(0.0, 1.0);
    if a < 0.999 {
        format!("rgba({r},{g},{b},{a:.3})")
    } else {
        format!("#{r:02x}{g:02x}{b:02x}")
    }
}

fn lerp_value(a: &AnimValue, b: &AnimValue, t: f64) -> String {
    match (a, b) {
        (AnimValue::Number(x, u1), AnimValue::Number(y, u2))
            if u1 == u2 || u1.is_empty() || u2.is_empty() =>
        {
            let unit = if u1.is_empty() { u2 } else { u1 };
            format!("{:.4}{unit}", x + (y - x) * t)
        }
        (AnimValue::Color(c1), AnimValue::Color(c2)) => format_color([
            c1[0] + (c2[0] - c1[0]) * t,
            c1[1] + (c2[1] - c1[1]) * t,
            c1[2] + (c2[2] - c1[2]) * t,
            c1[3] + (c2[3] - c1[3]) * t,
        ]),
        (AnimValue::NumberList(l1), AnimValue::NumberList(l2)) if l1.len() == l2.len() => l1
            .iter()
            .zip(l2)
            .map(|(x, y)| format!("{:.4}", x + (y - x) * t))
            .collect::<Vec<_>>()
            .join(" "),
        (AnimValue::Path(p1), AnimValue::Path(p2))
            if p1.len() == p2.len()
                && p1
                    .iter()
                    .zip(p2)
                    .all(|(c1, c2)| c1.cmd == c2.cmd && c1.nums.len() == c2.nums.len()) =>
        {
            let mut out = String::new();
            for (c1, c2) in p1.iter().zip(p2) {
                out.push(c1.cmd);
                for (i, (x, y)) in c1.nums.iter().zip(&c2.nums).enumerate() {
                    if i > 0 {
                        out.push(' ');
                    }
                    let _ = write!(out, "{:.3}", x + (y - x) * t);
                }
            }
            out
        }
        _ => {
            if t < 0.5 {
                value_to_string(a)
            } else {
                value_to_string(b)
            }
        }
    }
}

fn value_to_string(v: &AnimValue) -> String {
    match v {
        AnimValue::Number(x, u) => format!("{x:.4}{u}"),
        AnimValue::Color(c) => format_color(*c),
        AnimValue::NumberList(l) => l
            .iter()
            .map(|x| format!("{x:.4}"))
            .collect::<Vec<_>>()
            .join(" "),
        AnimValue::Path(p) => {
            let mut out = String::new();
            for c in p {
                out.push(c.cmd);
                for (i, x) in c.nums.iter().enumerate() {
                    if i > 0 {
                        out.push(' ');
                    }
                    let _ = write!(out, "{x:.3}");
                }
            }
            out
        }
        AnimValue::Discrete(s) => s.clone(),
    }
}

// ── SMIL ────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
enum SmilTarget {
    Parent,
    ById(String),
}

#[derive(Debug, Clone)]
enum SmilKind {
    Attr {
        name: String,
    },
    Transform {
        kind: String,
    },
    Motion {
        path: Vec<MotionSegment>,
        rotate: MotionRotate,
    },
}

#[derive(Debug, Clone, Copy)]
enum MotionRotate {
    None,
    Auto,
    AutoReverse,
    Angle(f64),
}

#[derive(Debug, Clone, Copy)]
struct MotionSegment {
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
    len: f64,
}

#[derive(Debug, Clone)]
struct SmilAnim {
    node: NodeId,
    target: SmilTarget,
    kind: SmilKind,
    begin_s: f64,
    dur_s: f64,
    repeat: RepeatCount,
    repeat_dur_s: Option<f64>,
    freeze: bool,
    additive_sum: bool,
    discrete: bool,
    values: Vec<String>,
    key_points: Vec<f64>,
    key_times: Vec<f64>,
    key_splines: Vec<CubicBezier>,
}

impl SmilAnim {
    fn eval(&self, time_s: f64) -> Option<String> {
        let local = time_s - self.begin_s;
        if local < 0.0 {
            return None;
        }
        let max_active = match (self.repeat, self.repeat_dur_s) {
            (RepeatCount::Infinite, None) => f64::INFINITY,
            (RepeatCount::Infinite, Some(rd)) => rd,
            (RepeatCount::Finite(n), None) => self.dur_s * f64::from(n),
            (RepeatCount::Finite(n), Some(rd)) => (self.dur_s * f64::from(n)).min(rd),
        };
        let progress = if local >= max_active {
            if !self.freeze {
                return None;
            }
            1.0
        } else {
            (local % self.dur_s) / self.dur_s
        };
        Some(match &self.kind {
            SmilKind::Attr { name } => self.eval_values(name, progress),
            SmilKind::Transform { kind } => {
                let raw = self.eval_transform_nums(progress);
                format_svg_transform(kind, &raw)
            }
            SmilKind::Motion { path, rotate } => {
                let dist = self.eval_motion_progress(progress);
                eval_motion(path, *rotate, dist)
            }
        })
    }

    fn eval_motion_progress(&self, progress: f64) -> f64 {
        let count = self.key_points.len();
        if count == 0 {
            return progress;
        }
        if count == 1 {
            return self.key_points[0].clamp(0.0, 1.0);
        }
        let (i0, i1, u) = self.segment_for(count, progress);
        let a = self.key_points[i0];
        let b = self.key_points[i1];
        (a + (b - a) * u).clamp(0.0, 1.0)
    }

    fn next_edge_s(&self, time_s: f64) -> AnimPace {
        let local = time_s - self.begin_s;
        if local < 0.0 {
            return AnimPace::HoldUntil(-local);
        }
        let max_active = match (self.repeat, self.repeat_dur_s) {
            (RepeatCount::Infinite, None) => f64::INFINITY,
            (RepeatCount::Infinite, Some(rd)) => rd,
            (RepeatCount::Finite(n), None) => self.dur_s * f64::from(n),
            (RepeatCount::Finite(n), Some(rd)) => (self.dur_s * f64::from(n)).min(rd),
        };
        if local >= max_active {
            return AnimPace::HoldUntil(f64::INFINITY);
        }
        let in_cycle = local % self.dur_s;
        let progress = in_cycle / self.dur_s;
        let count = if matches!(self.kind, SmilKind::Motion { .. }) && !self.key_points.is_empty() {
            self.key_points.len()
        } else {
            self.values.len()
        };
        if count <= 1 {
            return AnimPace::HoldUntil(self.dur_s - in_cycle);
        }
        if self.discrete {
            let next_p = if self.key_times.len() == count {
                self.key_times
                    .iter()
                    .copied()
                    .find(|&kt| kt > progress + 1e-6)
                    .unwrap_or(1.0)
            } else {
                let idx = ((progress * count as f64).floor() as usize).min(count - 1);
                ((idx + 1) as f64 / count as f64).min(1.0)
            };
            return AnimPace::HoldUntil(((next_p - progress) * self.dur_s).max(1e-3));
        }
        let (i0, i1, _) = self.segment_for(count, progress);
        if i0 == i1 {
            return AnimPace::HoldUntil(((1.0 - progress) * self.dur_s).max(1e-3));
        }
        let is_hold = if matches!(self.kind, SmilKind::Motion { .. }) && !self.key_points.is_empty()
        {
            (self.key_points[i0] - self.key_points[i1]).abs() < 1e-6
        } else {
            self.values.get(i0) == self.values.get(i1)
        };
        if is_hold {
            let t1 = if self.key_times.len() == count {
                self.key_times[i1]
            } else {
                i1 as f64 / (count - 1) as f64
            };
            AnimPace::HoldUntil(((t1 - progress) * self.dur_s).max(1e-3))
        } else {
            AnimPace::Continuous
        }
    }

    fn segment(&self, progress: f64) -> (usize, usize, f64) {
        self.segment_for(self.values.len(), progress)
    }

    fn segment_for(&self, count: usize, progress: f64) -> (usize, usize, f64) {
        if count <= 1 {
            return (0, 0, 0.0);
        }
        if self.discrete {
            if self.key_times.len() == count {
                let mut idx = 0;
                for (i, &kt) in self.key_times.iter().enumerate() {
                    if progress + 1e-9 >= kt {
                        idx = i;
                    } else {
                        break;
                    }
                }
                return (idx, idx, 0.0);
            }
            let idx = ((progress * count as f64).floor() as usize).min(count - 1);
            return (idx, idx, 0.0);
        }
        let times: Vec<f64> = if self.key_times.len() == count {
            self.key_times.clone()
        } else {
            (0..count).map(|i| i as f64 / (count - 1) as f64).collect()
        };
        if progress <= times[0] {
            return (0, 1, 0.0);
        }
        for i in 0..count - 1 {
            let t0 = times[i];
            let t1 = times[i + 1];
            if progress <= t1 || i == count - 2 {
                let span = (t1 - t0).max(1e-9);
                let mut u = ((progress - t0) / span).clamp(0.0, 1.0);
                if let Some(spline) = self.key_splines.get(i) {
                    u = spline.eval(u);
                }
                return (i, i + 1, u);
            }
        }
        (count - 1, count - 1, 0.0)
    }

    fn eval_values(&self, attr: &str, progress: f64) -> String {
        if self.values.is_empty() {
            return String::new();
        }
        let (i0, i1, u) = self.segment(progress);
        if i0 == i1 {
            return self.values[i0].clone();
        }
        let a = parse_anim_value(attr, &self.values[i0]);
        let b = parse_anim_value(attr, &self.values[i1]);
        lerp_value(&a, &b, u)
    }

    fn eval_transform_nums(&self, progress: f64) -> Vec<f64> {
        if self.values.is_empty() {
            return Vec::new();
        }
        let (i0, i1, u) = self.segment(progress);
        let a = parse_numbers(&self.values[i0]);
        if i0 == i1 {
            return a;
        }
        let b = parse_numbers(&self.values[i1]);
        let len = a.len().max(b.len());
        (0..len)
            .map(|i| {
                let x = a.get(i).copied().unwrap_or(0.0);
                let y = b.get(i).copied().unwrap_or(x);
                x + (y - x) * u
            })
            .collect()
    }
}

fn format_svg_transform(kind: &str, nums: &[f64]) -> String {
    let args = nums
        .iter()
        .map(|n| format!("{n:.3}"))
        .collect::<Vec<_>>()
        .join(" ");
    format!("{kind}({args})")
}

fn parse_motion_path(raw: &str) -> Vec<MotionSegment> {
    let Some(cmds) = parse_path_cmds(raw) else {
        return Vec::new();
    };
    let mut segs = Vec::new();
    let mut cx = 0.0_f64;
    let mut cy = 0.0_f64;
    let mut sx = 0.0_f64;
    let mut sy = 0.0_f64;
    let mut push_line = |x0: f64, y0: f64, x1: f64, y1: f64| {
        let len = (x1 - x0).hypot(y1 - y0);
        if len > 1e-6 {
            segs.push(MotionSegment {
                x0,
                y0,
                x1,
                y1,
                len,
            });
        }
    };
    for c in cmds {
        match c.cmd {
            'M' if c.nums.len() >= 2 => {
                cx = c.nums[0];
                cy = c.nums[1];
                sx = cx;
                sy = cy;
                for pair in c.nums[2..].as_chunks::<2>().0 {
                    push_line(cx, cy, pair[0], pair[1]);
                    cx = pair[0];
                    cy = pair[1];
                }
            }
            'm' if c.nums.len() >= 2 => {
                cx += c.nums[0];
                cy += c.nums[1];
                sx = cx;
                sy = cy;
                for pair in c.nums[2..].as_chunks::<2>().0 {
                    let (nx, ny) = (cx + pair[0], cy + pair[1]);
                    push_line(cx, cy, nx, ny);
                    cx = nx;
                    cy = ny;
                }
            }
            'L' => {
                for pair in c.nums.as_chunks::<2>().0 {
                    push_line(cx, cy, pair[0], pair[1]);
                    cx = pair[0];
                    cy = pair[1];
                }
            }
            'l' => {
                for pair in c.nums.as_chunks::<2>().0 {
                    let (nx, ny) = (cx + pair[0], cy + pair[1]);
                    push_line(cx, cy, nx, ny);
                    cx = nx;
                    cy = ny;
                }
            }
            'H' => {
                for &x in &c.nums {
                    push_line(cx, cy, x, cy);
                    cx = x;
                }
            }
            'h' => {
                for &dx in &c.nums {
                    push_line(cx, cy, cx + dx, cy);
                    cx += dx;
                }
            }
            'V' => {
                for &y in &c.nums {
                    push_line(cx, cy, cx, y);
                    cy = y;
                }
            }
            'v' => {
                for &dy in &c.nums {
                    push_line(cx, cy, cx, cy + dy);
                    cy += dy;
                }
            }
            'Q' => {
                for chunk in c.nums.as_chunks::<4>().0 {
                    let (x0, y0) = (cx, cy);
                    let mut px = x0;
                    let mut py = y0;
                    for step in 1..=16 {
                        let t = step as f64 / 16.0;
                        let u = 1.0 - t;
                        let nx = u * u * x0 + 2.0 * u * t * chunk[0] + t * t * chunk[2];
                        let ny = u * u * y0 + 2.0 * u * t * chunk[1] + t * t * chunk[3];
                        push_line(px, py, nx, ny);
                        px = nx;
                        py = ny;
                    }
                    cx = chunk[2];
                    cy = chunk[3];
                }
            }
            'q' => {
                for chunk in c.nums.as_chunks::<4>().0 {
                    let (x0, y0) = (cx, cy);
                    let (c1x, c1y) = (x0 + chunk[0], y0 + chunk[1]);
                    let (ex, ey) = (x0 + chunk[2], y0 + chunk[3]);
                    let mut px = x0;
                    let mut py = y0;
                    for step in 1..=16 {
                        let t = step as f64 / 16.0;
                        let u = 1.0 - t;
                        let nx = u * u * x0 + 2.0 * u * t * c1x + t * t * ex;
                        let ny = u * u * y0 + 2.0 * u * t * c1y + t * t * ey;
                        push_line(px, py, nx, ny);
                        px = nx;
                        py = ny;
                    }
                    cx = ex;
                    cy = ey;
                }
            }
            'c' => {
                for chunk in c.nums.as_chunks::<6>().0 {
                    let (x0, y0) = (cx, cy);
                    let (c1x, c1y) = (x0 + chunk[0], y0 + chunk[1]);
                    let (c2x, c2y) = (x0 + chunk[2], y0 + chunk[3]);
                    let (ex, ey) = (x0 + chunk[4], y0 + chunk[5]);
                    let mut px = x0;
                    let mut py = y0;
                    for step in 1..=8 {
                        let t = step as f64 / 8.0;
                        let u = 1.0 - t;
                        let nx = u * u * u * x0
                            + 3.0 * u * u * t * c1x
                            + 3.0 * u * t * t * c2x
                            + t * t * t * ex;
                        let ny = u * u * u * y0
                            + 3.0 * u * u * t * c1y
                            + 3.0 * u * t * t * c2y
                            + t * t * t * ey;
                        push_line(px, py, nx, ny);
                        px = nx;
                        py = ny;
                    }
                    cx = ex;
                    cy = ey;
                }
            }
            'C' => {
                for chunk in c.nums.as_chunks::<6>().0 {
                    let (x0, y0) = (cx, cy);
                    let mut px = x0;
                    let mut py = y0;
                    for step in 1..=8 {
                        let t = step as f64 / 8.0;
                        let u = 1.0 - t;
                        let nx = u * u * u * x0
                            + 3.0 * u * u * t * chunk[0]
                            + 3.0 * u * t * t * chunk[2]
                            + t * t * t * chunk[4];
                        let ny = u * u * u * y0
                            + 3.0 * u * u * t * chunk[1]
                            + 3.0 * u * t * t * chunk[3]
                            + t * t * t * chunk[5];
                        push_line(px, py, nx, ny);
                        px = nx;
                        py = ny;
                    }
                    cx = chunk[4];
                    cy = chunk[5];
                }
            }
            'Z' | 'z' => {
                push_line(cx, cy, sx, sy);
                cx = sx;
                cy = sy;
            }
            _ => {}
        }
    }
    segs
}

fn eval_motion(segs: &[MotionSegment], rotate: MotionRotate, progress: f64) -> String {
    if segs.is_empty() {
        return String::new();
    }
    let total: f64 = segs.iter().map(|s| s.len).sum();
    let target_dist = (progress.clamp(0.0, 1.0) * total).min(total);
    let mut acc = 0.0;
    let mut chosen = *segs.last().unwrap();
    let mut u = 1.0;
    for seg in segs {
        if acc + seg.len >= target_dist {
            chosen = *seg;
            u = ((target_dist - acc) / seg.len).clamp(0.0, 1.0);
            break;
        }
        acc += seg.len;
    }
    let x = chosen.x0 + (chosen.x1 - chosen.x0) * u;
    let y = chosen.y0 + (chosen.y1 - chosen.y0) * u;
    match rotate {
        MotionRotate::None => format!("translate({x:.3},{y:.3})"),
        MotionRotate::Auto => {
            let deg = (chosen.y1 - chosen.y0)
                .atan2(chosen.x1 - chosen.x0)
                .to_degrees();
            format!("translate({x:.3},{y:.3}) rotate({deg:.3})")
        }
        MotionRotate::AutoReverse => {
            let deg = (chosen.y1 - chosen.y0)
                .atan2(chosen.x1 - chosen.x0)
                .to_degrees()
                + 180.0;
            format!("translate({x:.3},{y:.3}) rotate({deg:.3})")
        }
        MotionRotate::Angle(deg) => format!("translate({x:.3},{y:.3}) rotate({deg:.3})"),
    }
}

fn collect_smil_anims<'a>(
    doc: &'a Document<'a>,
    id_map: &HashMap<&'a str, NodeId>,
) -> Vec<SmilAnim> {
    let mut out = Vec::new();
    for node in doc.descendants() {
        if out.len() >= MAX_ANIMS {
            break;
        }
        if !node.is_element() {
            continue;
        }
        let tag = node.tag_name().name();
        if !is_smil_tag(tag) {
            continue;
        }
        let dur_s = match (tag, node.attribute("dur")) {
            ("set", None) => 0.001,
            (_, Some(d)) => match parse_time_s(d) {
                Some(v) if v >= MIN_DURATION_S => v,
                _ => continue,
            },
            _ => continue,
        };
        let begin_s = node
            .attribute("begin")
            .and_then(|b| b.split(';').next())
            .and_then(parse_time_s)
            .unwrap_or(0.0);
        let repeat = parse_repeat_count(node.attribute("repeatCount"));
        let repeat_dur_s = node.attribute("repeatDur").and_then(parse_time_s);
        let freeze = node
            .attribute("fill")
            .is_some_and(|f| f.trim().eq_ignore_ascii_case("freeze"))
            || tag == "set";
        let additive_sum = node
            .attribute("additive")
            .is_some_and(|a| a.trim().eq_ignore_ascii_case("sum"));
        let discrete = tag == "set"
            || node
                .attribute("calcMode")
                .is_some_and(|m| m.trim().eq_ignore_ascii_case("discrete"));

        let href = node
            .attribute("href")
            .or_else(|| node.attribute(("http://www.w3.org/1999/xlink", "href")));
        let target = if let Some(id) = href.and_then(|h| h.trim().strip_prefix('#')) {
            if !id_map.contains_key(id) {
                continue;
            }
            SmilTarget::ById(id.to_owned())
        } else {
            SmilTarget::Parent
        };

        let values = if tag == "set" {
            match node.attribute("to") {
                Some(to) => vec![to.trim().to_owned()],
                None => continue,
            }
        } else if let Some(v) = node.attribute("values") {
            v.split(';')
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .collect()
        } else if let (Some(from), Some(to)) = (node.attribute("from"), node.attribute("to")) {
            vec![from.trim().to_owned(), to.trim().to_owned()]
        } else if let (Some(from), Some(by)) = (node.attribute("from"), node.attribute("by")) {
            if let (Some((f, u)), Some((d, _))) = (parse_number_unit(from), parse_number_unit(by)) {
                vec![from.trim().to_owned(), format!("{}{u}", f + d)]
            } else {
                vec![from.trim().to_owned()]
            }
        } else if let Some(to) = node.attribute("to") {
            let attr_name = node.attribute("attributeName").unwrap_or("");
            let parent_val = node
                .parent_element()
                .and_then(|p| p.attribute(attr_name))
                .unwrap_or("0");
            vec![parent_val.trim().to_owned(), to.trim().to_owned()]
        } else {
            Vec::new()
        };

        let key_points = node
            .attribute("keyPoints")
            .map(|kp| {
                kp.split(';')
                    .filter_map(|s| s.trim().parse::<f64>().ok())
                    .filter(|v| v.is_finite())
                    .collect()
            })
            .unwrap_or_default();
        let key_times = node
            .attribute("keyTimes")
            .map(|kt| {
                kt.split(';')
                    .filter_map(|s| s.trim().parse::<f64>().ok())
                    .collect()
            })
            .unwrap_or_default();
        let key_splines = node
            .attribute("keySplines")
            .map(|ks| {
                ks.split(';')
                    .filter_map(|seg| {
                        let nums = parse_numbers(seg);
                        if nums.len() == 4 {
                            Some(CubicBezier {
                                x1: nums[0],
                                y1: nums[1],
                                x2: nums[2],
                                y2: nums[3],
                            })
                        } else {
                            None
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();

        let kind = match tag {
            "animate" | "set" => {
                let Some(name) = node.attribute("attributeName") else {
                    continue;
                };
                if values.is_empty() {
                    continue;
                }
                SmilKind::Attr {
                    name: name.trim().to_owned(),
                }
            }
            "animateTransform" => {
                if values.is_empty() {
                    continue;
                }
                let kind = node
                    .attribute("type")
                    .unwrap_or("translate")
                    .trim()
                    .to_owned();
                SmilKind::Transform { kind }
            }
            "animateMotion" => {
                let path_attr = node.attribute("path").or_else(|| {
                    let mpath = node
                        .children()
                        .find(|c| c.is_element() && c.tag_name().name() == "mpath")?;
                    let target_href = mpath
                        .attribute("href")
                        .or_else(|| mpath.attribute(("http://www.w3.org/1999/xlink", "href")))?;
                    let target_id = target_href.trim().strip_prefix('#')?;
                    let path_node = doc.get_node(*id_map.get(target_id)?)?;
                    path_node.attribute("d")
                });
                let Some(raw_path) = path_attr else {
                    continue;
                };
                let path = parse_motion_path(raw_path);
                if path.is_empty() {
                    continue;
                }
                let rotate = match node.attribute("rotate").map(str::trim) {
                    Some("auto") => MotionRotate::Auto,
                    Some("auto-reverse") => MotionRotate::AutoReverse,
                    Some(angle) => angle
                        .parse::<f64>()
                        .ok()
                        .filter(|v| v.is_finite())
                        .map_or(MotionRotate::None, MotionRotate::Angle),
                    None => MotionRotate::None,
                };
                SmilKind::Motion { path, rotate }
            }
            _ => continue,
        };

        out.push(SmilAnim {
            node: node.id(),
            target,
            kind,
            begin_s,
            dur_s,
            repeat,
            repeat_dur_s,
            freeze,
            additive_sum,
            discrete,
            values,
            key_points,
            key_times,
            key_splines,
        });
    }
    out
}

fn resolve_smil_target<'a>(
    doc: &'a Document<'a>,
    anim: &SmilAnim,
    id_map: &HashMap<&'a str, NodeId>,
) -> Option<NodeId> {
    match &anim.target {
        SmilTarget::Parent => doc.get_node(anim.node)?.parent_element().map(|n| n.id()),
        SmilTarget::ById(id) => id_map.get(id.as_str()).copied(),
    }
}

// ── CSS @keyframes + animation ──────────────────────────────────────────────

#[derive(Debug, Clone)]
struct KeyframeStop {
    offset: f64,
    props: BTreeMap<String, String>,
}

#[derive(Debug, Clone)]
struct CssAnim {
    target: NodeId,
    stops: Vec<KeyframeStop>,
    dur_s: f64,
    delay_s: f64,
    timing: TimingFn,
    repeat: RepeatCount,
    direction: Direction,
    fill: FillMode,
    origin: Option<(f64, f64)>,
}

#[derive(Debug, Clone, Copy)]
enum Direction {
    Normal,
    Reverse,
    Alternate,
    AlternateReverse,
}

#[derive(Debug, Clone, Copy)]
enum FillMode {
    None,
    Forwards,
    Backwards,
    Both,
}

type PropMap = BTreeMap<String, String>;
type CssEval = (PropMap, Option<(f64, f64)>);
type KeyframeTable = HashMap<String, Vec<KeyframeStop>>;
type CssRuleList = Vec<(String, PropMap)>;
type ParsedCss = (KeyframeTable, CssRuleList, Vec<(usize, usize)>);

impl CssAnim {
    fn next_edge_s(&self, time_s: f64) -> AnimPace {
        let local = time_s - self.delay_s;
        if local < 0.0 {
            return AnimPace::HoldUntil(-local);
        }
        let max_active = match self.repeat {
            RepeatCount::Infinite => f64::INFINITY,
            RepeatCount::Finite(n) => self.dur_s * f64::from(n),
        };
        if local >= max_active {
            return AnimPace::HoldUntil(f64::INFINITY);
        }
        AnimPace::Continuous
    }

    fn eval(&self, time_s: f64) -> Option<CssEval> {
        let local = time_s - self.delay_s;
        if local < 0.0 {
            return if matches!(self.fill, FillMode::Backwards | FillMode::Both) {
                let p = match self.direction {
                    Direction::Reverse | Direction::AlternateReverse => 1.0,
                    _ => 0.0,
                };
                Some((sample_stops(&self.stops, p), self.origin))
            } else {
                None
            };
        }
        let max_active = match self.repeat {
            RepeatCount::Infinite => f64::INFINITY,
            RepeatCount::Finite(n) => self.dur_s * f64::from(n),
        };
        let (iter_idx, raw_p) = if local >= max_active {
            if !matches!(self.fill, FillMode::Forwards | FillMode::Both) {
                return None;
            }
            let last_iter = match self.repeat {
                RepeatCount::Finite(n) => n.saturating_sub(1),
                RepeatCount::Infinite => 0,
            };
            (last_iter, 1.0)
        } else {
            let iter = (local / self.dur_s).floor() as u32;
            (iter, (local % self.dur_s) / self.dur_s)
        };
        let directed = match self.direction {
            Direction::Normal => raw_p,
            Direction::Reverse => 1.0 - raw_p,
            Direction::Alternate => {
                if iter_idx % 2 == 1 {
                    1.0 - raw_p
                } else {
                    raw_p
                }
            }
            Direction::AlternateReverse => {
                if iter_idx % 2 == 0 {
                    1.0 - raw_p
                } else {
                    raw_p
                }
            }
        };
        let eased = self.timing.eval(directed);
        Some((sample_stops(&self.stops, eased), self.origin))
    }
}

fn sample_stops(stops: &[KeyframeStop], progress: f64) -> BTreeMap<String, String> {
    let mut all_props = HashSet::new();
    for s in stops {
        for k in s.props.keys() {
            all_props.insert(k.as_str());
        }
    }
    let mut out = BTreeMap::new();
    for prop in all_props {
        let relevant: Vec<(f64, &str)> = stops
            .iter()
            .filter_map(|s| s.props.get(prop).map(|v| (s.offset, v.as_str())))
            .collect();
        if relevant.is_empty() {
            continue;
        }
        let val = if relevant.len() == 1 || progress <= relevant[0].0 {
            relevant[0].1.to_owned()
        } else if progress >= relevant.last().unwrap().0 {
            relevant.last().unwrap().1.to_owned()
        } else {
            let mut found = relevant[0].1.to_owned();
            for pair in relevant.windows(2) {
                let (t0, v0) = pair[0];
                let (t1, v1) = pair[1];
                if progress >= t0 && progress <= t1 {
                    let u = ((progress - t0) / (t1 - t0).max(1e-9)).clamp(0.0, 1.0);
                    found = if prop == "transform" {
                        lerp_transform(v0, v1, u)
                    } else {
                        let a = parse_anim_value(prop, v0);
                        let b = parse_anim_value(prop, v1);
                        lerp_value(&a, &b, u)
                    };
                    break;
                }
            }
            found
        };
        out.insert(prop.to_owned(), val);
    }
    out
}

fn lerp_transform(a: &str, b: &str, u: f64) -> String {
    let fa = parse_transform_funcs(a);
    let fb = parse_transform_funcs(b);
    if fa.len() == fb.len() && fa.iter().zip(&fb).all(|((n1, _), (n2, _))| n1 == n2) {
        fa.iter()
            .zip(&fb)
            .map(|((name, args1), (_, args2))| {
                let len = args1.len().max(args2.len());
                let interp: Vec<String> = (0..len)
                    .map(|i| {
                        let x = args1.get(i).copied().unwrap_or(0.0);
                        let y = args2.get(i).copied().unwrap_or(x);
                        format!("{:.3}", x + (y - x) * u)
                    })
                    .collect();
                format!("{name}({})", interp.join(" "))
            })
            .collect::<Vec<_>>()
            .join(" ")
    } else if u < 0.5 {
        a.to_owned()
    } else {
        b.to_owned()
    }
}

fn parse_transform_funcs(raw: &str) -> Vec<(String, Vec<f64>)> {
    let mut out = Vec::new();
    let mut rest = raw.trim();
    while let Some(open) = rest.find('(') {
        let name = rest[..open].trim().to_ascii_lowercase();
        let after = &rest[open + 1..];
        let Some(close) = after.find(')') else {
            break;
        };
        let args = parse_numbers(&after[..close]);
        let normalized = match name.as_str() {
            "translatex" => (
                "translate".to_owned(),
                vec![args.first().copied().unwrap_or(0.0), 0.0],
            ),
            "translatey" => (
                "translate".to_owned(),
                vec![0.0, args.first().copied().unwrap_or(0.0)],
            ),
            "scalex" => (
                "scale".to_owned(),
                vec![args.first().copied().unwrap_or(1.0), 1.0],
            ),
            "scaley" => (
                "scale".to_owned(),
                vec![1.0, args.first().copied().unwrap_or(1.0)],
            ),
            "rotate" => (
                "rotate".to_owned(),
                vec![args.first().copied().unwrap_or(0.0)],
            ),
            "skewx" => (
                "skewX".to_owned(),
                vec![args.first().copied().unwrap_or(0.0)],
            ),
            "skewy" => (
                "skewY".to_owned(),
                vec![args.first().copied().unwrap_or(0.0)],
            ),
            "translate" | "scale" | "matrix" => (name, args),
            _ => (name, args),
        };
        out.push(normalized);
        rest = after[close + 1..].trim();
    }
    out
}

fn strip_css_comments(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(start) = rest.find("/*") {
        out.push_str(&rest[..start]);
        if let Some(end) = rest[start + 2..].find("*/") {
            rest = &rest[start + 2 + end + 2..];
        } else {
            return out;
        }
    }
    out.push_str(rest);
    out
}

#[derive(Debug, Default)]
struct CssAnimSpec {
    name: Option<String>,
    dur_s: Option<f64>,
    delay_s: f64,
    timing: Option<TimingFn>,
    repeat: Option<RepeatCount>,
    direction: Option<Direction>,
    fill: Option<FillMode>,
    paused: bool,
    origin: Option<(f64, f64)>,
}

fn parse_timing_fn(raw: &str) -> Option<TimingFn> {
    let s = raw.trim().to_ascii_lowercase();
    match s.as_str() {
        "linear" => Some(TimingFn::Linear),
        "ease" => Some(TimingFn::Bezier(CubicBezier::EASE)),
        "ease-in" => Some(TimingFn::Bezier(CubicBezier::EASE_IN)),
        "ease-out" => Some(TimingFn::Bezier(CubicBezier::EASE_OUT)),
        "ease-in-out" => Some(TimingFn::Bezier(CubicBezier::EASE_IN_OUT)),
        "step-start" => Some(TimingFn::Steps {
            count: 1,
            jump_start: true,
        }),
        "step-end" => Some(TimingFn::Steps {
            count: 1,
            jump_start: false,
        }),
        _ if s.starts_with("cubic-bezier(") && s.ends_with(')') => {
            let nums = parse_numbers(&s[13..s.len() - 1]);
            if nums.len() == 4 {
                Some(TimingFn::Bezier(CubicBezier {
                    x1: nums[0],
                    y1: nums[1],
                    x2: nums[2],
                    y2: nums[3],
                }))
            } else {
                None
            }
        }
        _ if s.starts_with("steps(") && s.ends_with(')') => {
            let inner = &s[6..s.len() - 1];
            let mut parts = inner.split(',').map(str::trim);
            let count = parts.next()?.parse::<usize>().ok()?.max(1);
            let jump_start = parts
                .next()
                .is_some_and(|p| p == "start" || p == "jump-start");
            Some(TimingFn::Steps { count, jump_start })
        }
        _ => None,
    }
}

fn apply_css_decl(spec: &mut CssAnimSpec, prop: &str, val: &str) {
    let prop = prop.trim().to_ascii_lowercase();
    let val = val.trim();
    match prop.as_str() {
        "animation-name" => spec.name = Some(val.to_owned()),
        "animation-duration" => spec.dur_s = parse_time_s(val),
        "animation-delay" => {
            if let Some(d) = parse_time_s(val) {
                spec.delay_s = d;
            }
        }
        "animation-timing-function" => spec.timing = parse_timing_fn(val),
        "animation-iteration-count" => spec.repeat = Some(parse_repeat_count(Some(val))),
        "animation-direction" => {
            spec.direction = match val.to_ascii_lowercase().as_str() {
                "normal" => Some(Direction::Normal),
                "reverse" => Some(Direction::Reverse),
                "alternate" => Some(Direction::Alternate),
                "alternate-reverse" => Some(Direction::AlternateReverse),
                _ => None,
            };
        }
        "animation-fill-mode" => {
            spec.fill = match val.to_ascii_lowercase().as_str() {
                "none" => Some(FillMode::None),
                "forwards" => Some(FillMode::Forwards),
                "backwards" => Some(FillMode::Backwards),
                "both" => Some(FillMode::Both),
                _ => None,
            };
        }
        "animation-play-state" => {
            spec.paused = val.eq_ignore_ascii_case("paused");
        }
        "transform-origin" => {
            let nums = parse_numbers(val);
            if nums.len() >= 2 {
                spec.origin = Some((nums[0], nums[1]));
            }
        }
        "animation" => {
            let mut times_seen = 0;
            for tok in split_css_tokens(val) {
                let low = tok.to_ascii_lowercase();
                if let Some(t) = parse_time_s(&low) {
                    if times_seen == 0 {
                        spec.dur_s = Some(t);
                    } else {
                        spec.delay_s = t;
                    }
                    times_seen += 1;
                } else if let Some(tf) = parse_timing_fn(&low) {
                    spec.timing = Some(tf);
                } else if low == "infinite" {
                    spec.repeat = Some(RepeatCount::Infinite);
                } else if matches!(
                    low.as_str(),
                    "normal" | "reverse" | "alternate" | "alternate-reverse"
                ) {
                    apply_css_decl(spec, "animation-direction", &low);
                } else if matches!(low.as_str(), "none" | "forwards" | "backwards" | "both") {
                    apply_css_decl(spec, "animation-fill-mode", &low);
                } else if matches!(low.as_str(), "running" | "paused") {
                    apply_css_decl(spec, "animation-play-state", &low);
                } else if let Ok(n) = low.parse::<f64>() {
                    if n.is_finite() && n > 0.0 {
                        spec.repeat = Some(RepeatCount::Finite(n.ceil().min(10_000.0) as u32));
                    }
                } else if !low.is_empty() && spec.name.is_none() {
                    spec.name = Some(tok.to_owned());
                }
            }
        }
        _ => {}
    }
}

fn split_css_tokens(val: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut start = None;
    for (i, ch) in val.char_indices() {
        match ch {
            '(' => {
                depth += 1;
                start.get_or_insert(i);
            }
            ')' => depth = depth.saturating_sub(1),
            c if c.is_whitespace() && depth == 0 => {
                if let Some(s) = start.take() {
                    out.push(&val[s..i]);
                }
            }
            _ => {
                start.get_or_insert(i);
            }
        }
    }
    if let Some(s) = start {
        out.push(&val[s..]);
    }
    out
}

fn parse_keyframes_block(css: &str) -> ParsedCss {
    let mut keyframes: HashMap<String, Vec<KeyframeStop>> = HashMap::new();
    let mut rules: Vec<(String, BTreeMap<String, String>)> = Vec::new();
    let mut kf_ranges = Vec::new();
    let bytes = css.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let header_start = i;
        while i < bytes.len() && bytes[i] != b'{' {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let header = css[header_start..i].trim();
        let body_start = i + 1;
        let mut depth = 1usize;
        i += 1;
        while i < bytes.len() && depth > 0 {
            if bytes[i] == b'{' {
                depth += 1;
            } else if bytes[i] == b'}' {
                depth -= 1;
            }
            i += 1;
        }
        let body_end = if depth == 0 { i - 1 } else { i };
        let body = &css[body_start..body_end];
        if let Some(name) = header
            .strip_prefix("@keyframes")
            .or_else(|| header.strip_prefix("@-webkit-keyframes"))
        {
            kf_ranges.push((header_start, i));
            let stops = parse_keyframe_stops(body);
            if !stops.is_empty() {
                keyframes.insert(name.trim().to_owned(), stops);
            }
        } else if !header.starts_with('@') {
            let decls = parse_css_decls(body);
            for sel in header.split(',') {
                let sel = sel.trim();
                if !sel.is_empty() {
                    rules.push((sel.to_owned(), decls.clone()));
                }
            }
        }
    }
    (keyframes, rules, kf_ranges)
}

fn parse_keyframe_stops(body: &str) -> Vec<KeyframeStop> {
    let mut stops = Vec::new();
    let bytes = body.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let sel_start = i;
        while i < bytes.len() && bytes[i] != b'{' {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let sel = body[sel_start..i].trim();
        let decl_start = i + 1;
        while i < bytes.len() && bytes[i] != b'}' {
            i += 1;
        }
        let decls = parse_css_decls(&body[decl_start..i.min(bytes.len())]);
        i = (i + 1).min(bytes.len());
        for part in sel.split(',') {
            let p = part.trim().to_ascii_lowercase();
            let offset = if p == "from" {
                Some(0.0)
            } else if p == "to" {
                Some(1.0)
            } else if let Some(pct) = p.strip_suffix('%') {
                pct.trim()
                    .parse::<f64>()
                    .ok()
                    .map(|v| (v / 100.0).clamp(0.0, 1.0))
            } else {
                None
            };
            if let Some(off) = offset {
                stops.push(KeyframeStop {
                    offset: off,
                    props: decls.clone(),
                });
            }
        }
    }
    stops.sort_by(|a, b| a.offset.total_cmp(&b.offset));
    stops
}

fn parse_css_decls(body: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for item in body.split(';') {
        if let Some((k, v)) = item.split_once(':') {
            let k = k.trim().to_ascii_lowercase();
            let v = v.trim();
            if !k.is_empty() && !v.is_empty() {
                map.insert(k, v.to_owned());
            }
        }
    }
    map
}

fn selector_matches(node: Node<'_, '_>, selector: &str) -> bool {
    let mut parts: Vec<&str> = Vec::new();
    let mut child_flags: Vec<bool> = Vec::new();
    let mut next_child = false;
    for tok in selector.split_whitespace() {
        if tok == ">" {
            next_child = true;
        } else {
            parts.push(tok);
            child_flags.push(next_child);
            next_child = false;
        }
    }
    let Some((&last, rest)) = parts.split_last() else {
        return false;
    };
    if !simple_selector_matches(node, last) {
        return false;
    }
    let mut cur = node;
    for (idx, &part) in rest.iter().enumerate().rev() {
        let direct = child_flags.get(idx + 1).copied().unwrap_or(false);
        if direct {
            let Some(parent) = cur.parent_element() else {
                return false;
            };
            if !simple_selector_matches(parent, part) {
                return false;
            }
            cur = parent;
        } else {
            let mut found = None;
            let mut anc = cur.parent_element();
            while let Some(a) = anc {
                if simple_selector_matches(a, part) {
                    found = Some(a);
                    break;
                }
                anc = a.parent_element();
            }
            let Some(matched) = found else {
                return false;
            };
            cur = matched;
        }
    }
    true
}

fn simple_selector_matches(node: Node<'_, '_>, sel: &str) -> bool {
    if !node.is_element() || sel.is_empty() {
        return false;
    }
    if sel == "*" {
        return true;
    }
    let mut rest = sel;
    let mut tag_part = "";
    let mut ids = Vec::new();
    let mut classes = Vec::new();
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix('#') {
            let end = after.find(['#', '.']).unwrap_or(after.len());
            ids.push(&after[..end]);
            rest = &after[end..];
        } else if let Some(after) = rest.strip_prefix('.') {
            let end = after.find(['#', '.']).unwrap_or(after.len());
            classes.push(&after[..end]);
            rest = &after[end..];
        } else {
            let end = rest.find(['#', '.']).unwrap_or(rest.len());
            tag_part = &rest[..end];
            rest = &rest[end..];
        }
    }
    if !tag_part.is_empty() && node.tag_name().name() != tag_part {
        return false;
    }
    if !ids.is_empty() {
        let Some(node_id) = node.attribute("id") else {
            return false;
        };
        if !ids.iter().all(|id| *id == node_id) {
            return false;
        }
    }
    if !classes.is_empty() {
        let node_classes: Vec<&str> = node
            .attribute("class")
            .map(|c| c.split_whitespace().collect())
            .unwrap_or_default();
        if !classes.iter().all(|cl| node_classes.contains(cl)) {
            return false;
        }
    }
    true
}

fn collect_css_anims(doc: &Document<'_>, _source: &str) -> (Vec<CssAnim>, Vec<(usize, usize)>) {
    let mut combined_css = String::new();
    for node in doc.descendants() {
        if node.is_element() && node.tag_name().name() == "style" {
            for child in node.children() {
                if let Some(text) = child.text() {
                    if combined_css.len() + text.len() <= MAX_STYLE_BYTES {
                        combined_css.push_str(text);
                        combined_css.push('\n');
                    }
                }
            }
        }
    }
    if combined_css.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let clean_css = strip_css_comments(&combined_css);
    let (keyframes, rules, kf_ranges) = parse_keyframes_block(&clean_css);
    if keyframes.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let mut out = Vec::new();
    for node in doc.descendants() {
        if out.len() >= MAX_ANIMS {
            break;
        }
        if !node.is_element() {
            continue;
        }
        let mut spec = CssAnimSpec::default();
        for (sel, decls) in &rules {
            if selector_matches(node, sel) {
                for (k, v) in decls {
                    apply_css_decl(&mut spec, k, v);
                }
            }
        }
        if let Some(inline) = node.attribute("style") {
            for (k, v) in parse_css_decls(inline) {
                apply_css_decl(&mut spec, &k, &v);
            }
        }
        if spec.paused {
            continue;
        }
        let (Some(name), Some(dur_s)) = (spec.name, spec.dur_s) else {
            continue;
        };
        if dur_s < MIN_DURATION_S {
            continue;
        }
        let Some(stops) = keyframes.get(&name) else {
            continue;
        };
        out.push(CssAnim {
            target: node.id(),
            stops: stops.clone(),
            dur_s,
            delay_s: spec.delay_s,
            timing: spec.timing.unwrap_or(TimingFn::Bezier(CubicBezier::EASE)),
            repeat: spec.repeat.unwrap_or(RepeatCount::Finite(1)),
            direction: spec.direction.unwrap_or(Direction::Normal),
            fill: spec.fill.unwrap_or(FillMode::None),
            origin: spec.origin,
        });
    }
    (out, kf_ranges)
}

// ── XML serialization ───────────────────────────────────────────────────────

fn escape_xml_text(s: &str, out: &mut String) {
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
}

fn escape_xml_attr(s: &str, out: &mut String) {
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(ch),
        }
    }
}

fn strip_keyframes_from_style(css: &str) -> String {
    let clean = strip_css_comments(css);
    let (_, _, ranges) = parse_keyframes_block(&clean);
    if ranges.is_empty() {
        return clean;
    }
    let mut out = String::with_capacity(clean.len());
    let mut pos = 0;
    for (s, e) in ranges {
        if s >= pos && s <= clean.len() {
            out.push_str(&clean[pos..s]);
            pos = e.min(clean.len());
        }
    }
    out.push_str(&clean[pos..]);
    out
}

/// Returns the non-empty prefix bound to `ns` in scope on `node`, skipping
/// default (`xmlns="..."`) namespace entries that cannot qualify attributes.
fn non_empty_prefix<'a>(node: Node<'a, '_>, ns: &str) -> Option<&'a str> {
    node.namespaces()
        .find(|n| n.uri() == ns && n.name().is_some_and(|p| !p.is_empty()))
        .and_then(|n| n.name())
}

#[allow(clippy::too_many_arguments)]
fn write_node(
    node: Node<'_, '_>,
    out: &mut String,
    attr_overrides: &HashMap<NodeId, BTreeMap<String, String>>,
    style_overrides: &HashMap<NodeId, BTreeMap<String, String>>,
    transform_replaces: &HashMap<NodeId, String>,
    transform_appends: &HashMap<NodeId, Vec<String>>,
    motion_transforms: &HashMap<NodeId, String>,
    _style_ranges: &[(usize, usize)],
) {
    if node.is_text() {
        if let Some(t) = node.text() {
            escape_xml_text(t, out);
        }
        return;
    }
    if !node.is_element() {
        return;
    }
    let tag = node.tag_name().name();
    if is_smil_tag(tag) {
        return;
    }

    let is_root = node.parent().is_some_and(|p| p.is_root());
    let tag_prefix = node
        .tag_name()
        .namespace()
        .filter(|ns| Some(*ns) != node.default_namespace())
        .and_then(|ns| non_empty_prefix(node, ns));
    out.push('<');
    if let Some(prefix) = tag_prefix {
        out.push_str(prefix);
        out.push(':');
    }
    out.push_str(tag);

    // Emit namespaces declared on this element.
    for ns in node.namespaces() {
        let already_parent = !is_root
            && node.parent_element().is_some_and(|p| {
                p.namespaces()
                    .any(|pn| pn.name() == ns.name() && pn.uri() == ns.uri())
            });
        if already_parent {
            continue;
        }
        match ns.name() {
            Some(prefix) => {
                out.push_str(" xmlns:");
                out.push_str(prefix);
                out.push_str("=\"");
                escape_xml_attr(ns.uri(), out);
                out.push('"');
            }
            None => {
                out.push_str(" xmlns=\"");
                escape_xml_attr(ns.uri(), out);
                out.push('"');
            }
        }
    }

    let attrs = attr_overrides.get(&node.id());
    let styles = style_overrides.get(&node.id());
    let tf_replace = transform_replaces.get(&node.id());
    let tf_append = transform_appends.get(&node.id());
    let motion_tf = motion_transforms.get(&node.id());

    let mut written_attrs = HashSet::new();
    let mut existing_style = String::new();
    let mut existing_transform = String::new();

    for attr in node.attributes() {
        let name = attr.name();
        if let Some(ns) = attr.namespace() {
            let prefix = if ns == "http://www.w3.org/XML/1998/namespace" {
                Some("xml")
            } else {
                non_empty_prefix(node, ns)
            };
            let Some(prefix) = prefix else {
                continue;
            };
            out.push(' ');
            out.push_str(prefix);
            out.push(':');
            out.push_str(name);
            out.push_str("=\"");
            escape_xml_attr(attr.value(), out);
            out.push('"');
            continue;
        }
        if name == "style" {
            existing_style = attr.value().to_owned();
            continue;
        }
        if name == "transform" {
            existing_transform = attr.value().to_owned();
            continue;
        }
        if let Some(ov) = attrs.and_then(|m| m.get(name)) {
            out.push(' ');
            out.push_str(name);
            out.push_str("=\"");
            escape_xml_attr(ov, out);
            out.push('"');
            written_attrs.insert(name);
            continue;
        }
        // Skip presentation attributes overridden by inline style so stale
        // attributes (e.g. `opacity="0"`) never compete with evaluated frames.
        if styles.is_some_and(|m| m.contains_key(name)) {
            continue;
        }
        out.push(' ');
        out.push_str(name);
        out.push_str("=\"");
        escape_xml_attr(attr.value(), out);
        out.push('"');
    }

    if let Some(map) = attrs {
        for (name, val) in map {
            if !written_attrs.contains(name.as_str()) {
                out.push(' ');
                out.push_str(name);
                out.push_str("=\"");
                escape_xml_attr(val, out);
                out.push('"');
            }
        }
    }

    // Merge transform overrides cleanly.
    let mut final_tf = if let Some(rep) = tf_replace {
        rep.clone()
    } else {
        existing_transform
    };
    if let Some(appends) = tf_append {
        for part in appends {
            if !final_tf.is_empty() {
                final_tf.push(' ');
            }
            final_tf.push_str(part);
        }
    }
    if let Some(mtf) = motion_tf {
        if final_tf.is_empty() {
            final_tf = mtf.clone();
        } else {
            final_tf = format!("{mtf} {final_tf}");
        }
    }
    if !final_tf.is_empty() {
        out.push_str(" transform=\"");
        escape_xml_attr(&final_tf, out);
        out.push('"');
    }

    // Merge style overrides cleanly.
    if !existing_style.is_empty() || styles.is_some() {
        let mut decls = parse_css_decls(&existing_style);
        if let Some(map) = styles {
            for (k, v) in map {
                decls.insert(k.clone(), v.clone());
            }
        }
        // Drop animation declarations on evaluated frames.
        decls.retain(|k, _| !k.starts_with("animation"));
        if !decls.is_empty() {
            out.push_str(" style=\"");
            let joined = decls
                .iter()
                .map(|(k, v)| format!("{k}:{v}"))
                .collect::<Vec<_>>()
                .join(";");
            escape_xml_attr(&joined, out);
            out.push('"');
        }
    }

    if tag == "style" {
        out.push('>');
        let mut css = String::new();
        for child in node.children() {
            if let Some(t) = child.text() {
                css.push_str(t);
            }
        }
        let stripped = strip_keyframes_from_style(&css);
        escape_xml_text(&stripped, out);
        out.push_str("</");
        if let Some(prefix) = tag_prefix {
            out.push_str(prefix);
            out.push(':');
        }
        out.push_str(tag);
        out.push('>');
        return;
    }

    if !node.has_children() {
        out.push_str("/>");
        return;
    }
    out.push('>');
    for child in node.children() {
        write_node(
            child,
            out,
            attr_overrides,
            style_overrides,
            transform_replaces,
            transform_appends,
            motion_transforms,
            _style_ranges,
        );
    }
    out.push_str("</");
    if let Some(prefix) = tag_prefix {
        out.push_str(prefix);
        out.push(':');
    }
    out.push_str(tag);
    out.push('>');
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn static_and_script_only_svgs_return_none() {
        assert!(analyze(r#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><rect width="10" height="10" fill="red"/></svg>"#).is_none());
        assert!(analyze(r#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><script>setInterval(()=>{}, 16)</script><circle r="4"/></svg>"#).is_none());
    }

    #[test]
    fn smil_animate_evaluates_numeric_color_path_and_set() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="40">
            <rect id="r" x="0" y="0" width="10" height="10" fill="#000000">
                <animate attributeName="x" from="0" to="20" dur="1s" repeatCount="indefinite"/>
                <animate attributeName="fill" values="#ff0000;#0000ff" dur="1s" repeatCount="indefinite"/>
                <set attributeName="visibility" to="hidden" begin="0.5s"/>
            </rect>
            <path d="M0 0 L10 0">
                <animate attributeName="d" values="M0 0 L10 0;M0 0 L20 10" dur="1s" repeatCount="indefinite"/>
            </path>
        </svg>"##;
        let plan = analyze(svg).expect("SMIL plan");
        assert_eq!(plan.repeat(), RepeatCount::Infinite);
        assert!((plan.duration_s() - 1.0).abs() < 1e-6);
        let f0 = plan.render_at(0.0).unwrap();
        let f5 = plan.render_at(0.5).unwrap();
        assert!(f0.contains("x=\"0.0000\""));
        assert!(f5.contains("x=\"10.0000\""));
        assert!(f5.contains("visibility:hidden"));
        assert!(f5.contains("M0.000 0.000L15.000 5.000"));
        assert!(!f5.contains("<animate"), "SMIL nodes stripped");
    }

    #[test]
    fn smil_animate_transform_and_motion() {
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="60" height="60">
            <rect width="10" height="10">
                <animateTransform attributeName="transform" type="rotate" from="0 5 5" to="360 5 5" dur="2s" repeatCount="3"/>
                <animateMotion path="M0 0 L40 0" rotate="auto" dur="2s" repeatCount="3"/>
            </rect>
        </svg>"#;
        let plan = analyze(svg).expect("transform+motion plan");
        assert_eq!(plan.repeat(), RepeatCount::Finite(1));
        assert!((plan.duration_s() - 6.0).abs() < 1e-6);
        let mid = plan.render_at(1.0).unwrap();
        assert!(mid.contains("rotate(180.000 5.000 5.000)"));
        assert!(mid.contains("translate(20.000,0.000)"));
    }

    #[test]
    fn css_keyframes_supports_alternate_steps_bezier_and_transform_origin() {
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="40">
            <style>
                @keyframes spin { from { transform: rotate(0deg); } to { transform: rotate(180deg); } }
                @keyframes pulse { 0% { opacity: 0.2; } 100% { opacity: 1.0; } }
                .box { animation: spin 1s linear infinite alternate; transform-origin: 20px 20px; }
                #dot { animation: pulse 2s steps(2, end) 2 forwards; }
            </style>
            <rect class="box" width="40" height="40"/>
            <circle id="dot" r="5"/>
        </svg>"#;
        let plan = analyze(svg).expect("CSS plan");
        assert_eq!(plan.repeat(), RepeatCount::Infinite);
        let mid = plan.render_at(0.5).unwrap();
        assert!(mid.contains("translate(20.000,20.000) rotate(90.000) translate(-20.000,-20.000)"));
        assert!(
            !mid.contains("@keyframes"),
            "@keyframes stripped from output"
        );
    }

    #[test]
    fn sample_times_distributes_evenly_when_duration_exceeds_frame_cap() {
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10">
            <rect width="10" height="10">
                <animate attributeName="opacity" from="0" to="1" dur="10s" repeatCount="indefinite"/>
            </rect>
        </svg>"#;
        let plan = analyze(svg).unwrap();
        let samples = plan.sample_times(20);
        assert_eq!(samples.len(), 20);
        assert_eq!(samples[0].1, 500);
        assert!((samples[19].0 - 9.5).abs() < 1e-6);
    }

    #[test]
    fn css_infinite_alternate_doubles_cycle_duration() {
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="40">
            <style>
                @keyframes pulse { from { opacity: 0; } to { opacity: 1; } }
                .box { animation: pulse 0.4s linear infinite alternate; }
            </style>
            <rect class="box" width="40" height="40"/>
        </svg>"#;
        let plan = analyze(svg).expect("alternate plan");
        assert_eq!(plan.repeat(), RepeatCount::Infinite);
        assert!((plan.duration_s() - 0.8).abs() < 1e-6);
        let fwd = plan.render_at(0.2).unwrap();
        let rev = plan.render_at(0.6).unwrap();
        assert!(fwd.contains("opacity:0.5000"), "{fwd}");
        assert!(rev.contains("opacity:0.5000"), "{rev}");
    }

    #[test]
    fn multiple_infinite_animations_use_lcm_cycle_capped() {
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20">
            <rect width="10" height="10">
                <animate attributeName="x" from="0" to="10" dur="1s" repeatCount="indefinite"/>
                <animate attributeName="y" from="0" to="10" dur="1.5s" repeatCount="indefinite"/>
            </rect>
        </svg>"#;
        let plan = analyze(svg).expect("lcm plan");
        assert_eq!(plan.repeat(), RepeatCount::Infinite);
        assert!((plan.duration_s() - 3.0).abs() < 1e-6);

        let coprime = r#"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20">
            <rect width="10" height="10">
                <animate attributeName="x" from="0" to="10" dur="7s" repeatCount="indefinite"/>
                <animate attributeName="y" from="0" to="10" dur="5s" repeatCount="indefinite"/>
            </rect>
        </svg>"#;
        let plan = analyze(coprime).expect("capped lcm plan");
        assert_eq!(plan.repeat(), RepeatCount::Infinite);
        assert!((plan.duration_s() - MAX_DURATION_S).abs() < 1e-6);
    }

    #[test]
    fn preserves_xml_and_foreign_namespaces_and_prefixed_elements() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:svg="http://www.w3.org/2000/svg" xmlns:inkscape="http://www.inkscape.org/namespaces/inkscape" xmlns:xl="http://www.w3.org/1999/xlink" version="1.1" inkscape:version="1.3" svg:custom="ok" xml:space="preserve" width="20" height="20">
            <defs><rect id="box" width="5" height="5"/></defs>
            <inkscape:note/>
            <use xl:href="#box">
                <animate attributeName="x" from="0" to="10" dur="1s" repeatCount="indefinite"/>
            </use>
        </svg>"##;
        let plan = analyze(svg).expect("namespaced plan");
        let frame = plan.render_at(0.5).expect("frame");
        assert!(frame.contains("inkscape:version=\"1.3\""), "{frame}");
        assert!(frame.contains("svg:custom=\"ok\""), "{frame}");
        assert!(frame.contains("xml:space=\"preserve\""), "{frame}");
        assert!(frame.contains("xl:href=\"#box\""), "{frame}");
        assert!(frame.contains("<inkscape:note/>"), "{frame}");
        assert!(
            frame.matches(" version=\"").count() == 1,
            "duplicate version attr: {frame}"
        );
        roxmltree::Document::parse(&frame).expect("re-parses as valid XML");

        let prefixed_style = r#"<svg:svg xmlns:svg="http://www.w3.org/2000/svg" width="20" height="20">
            <svg:style>@keyframes fade { from { opacity: 0; } to { opacity: 1; } } .a { animation: fade 1s linear infinite; }</svg:style>
            <svg:rect class="a" width="20" height="20"/>
        </svg:svg>"#;
        let plan = analyze(prefixed_style).expect("prefixed style plan");
        let frame = plan.render_at(0.5).expect("prefixed style frame");
        assert!(frame.contains("<svg:style>"), "{frame}");
        assert!(frame.contains("</svg:style>"), "{frame}");
        roxmltree::Document::parse(&frame).expect("prefixed style frame re-parses as valid XML");
    }

    #[test]
    fn interpolates_color_alpha_channel() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20">
            <rect width="20" height="20" fill="transparent">
                <animate attributeName="fill" from="transparent" to="#ff0000" dur="1s" repeatCount="indefinite"/>
            </rect>
        </svg>"##;
        let plan = analyze(svg).expect("alpha plan");
        let start = plan.render_at(0.0).unwrap();
        let mid = plan.render_at(0.5).unwrap();
        assert!(start.contains("fill:rgba(0,0,0,0.000)"), "{start}");
        assert!(mid.contains("fill:rgba(128,0,0,0.500)"), "{mid}");
    }

    #[test]
    fn discrete_keytimes_and_mpath_quadratic_keypoints_and_long_duration() {
        // Matches agents-workspace mascot & strip patterns:
        // - 24s cycle (not truncated at 12s)
        // - calcMode="discrete" with keyTimes ending < 1.0
        // - <animateMotion> using <mpath href="#..."/>, quadratic Q curve, and keyPoints
        // - stale opacity="0" attribute overridden cleanly by inline style
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="860" height="100">
            <path id="bolt1" d="M100 50Q200 0 300 50" fill="none"/>
            <clipPath id="type">
                <rect x="0" y="0" height="20" width="100">
                    <animate attributeName="width" dur="16s" repeatCount="indefinite"
                        calcMode="discrete" values="0;50;100;0" keyTimes="0.0;0.1;0.2;0.95"/>
                </rect>
            </clipPath>
            <g id="actor" opacity="0">
                <animate attributeName="opacity" dur="24s" repeatCount="indefinite"
                    calcMode="discrete" values="0;1;0" keyTimes="0.0;0.6;0.8"/>
            </g>
            <g id="spark" opacity="0">
                <animateMotion dur="24s" repeatCount="indefinite" calcMode="linear"
                    keyPoints="0;0;1;1" keyTimes="0;0.25;0.5;1">
                    <mpath href="#bolt1"/>
                </animateMotion>
                <animate attributeName="opacity" dur="24s" repeatCount="indefinite"
                    calcMode="discrete" values="0;1;0" keyTimes="0;0.25;0.5"/>
            </g>
        </svg>"##;
        let plan = analyze(svg).expect("plan");
        // LCM(16s, 24s) = 48s capped at MAX_DURATION_S (30s); verify > 12s!
        assert!(plan.duration_s() >= 24.0, "got {}", plan.duration_s());

        // Discrete keyTimes: clip width is 0 at t=0, 50 at t=2s (0.125), 100 at t=8s (0.5), 0 at t=15.5s (0.96875).
        let f_type_0 = plan.render_at(0.0).unwrap();
        let f_type_1 = plan.render_at(2.0).unwrap();
        let f_type_2 = plan.render_at(8.0).unwrap();
        let f_type_3 = plan.render_at(15.5).unwrap();
        assert!(f_type_0.contains("width=\"0\""), "{f_type_0}");
        assert!(f_type_1.contains("width=\"50\""), "{f_type_1}");
        assert!(f_type_2.contains("width=\"100\""), "{f_type_2}");
        assert!(f_type_3.contains("width=\"0\""), "{f_type_3}");

        // Actor opacity: 0 before 14.4s (0.6), 1 at 16s (0.667), 0 after 19.2s (0.8).
        let f_early = plan.render_at(12.0).unwrap();
        let f_mid = plan.render_at(16.0).unwrap();
        let f_late = plan.render_at(21.0).unwrap();
        assert!(f_early.contains("style=\"opacity:0\""), "{f_early}");
        assert!(
            f_mid.contains("style=\"opacity:1\"") && !f_mid.contains("opacity=\"0\""),
            "stale presentation attr should not remain when overridden: {f_mid}"
        );
        assert!(f_late.contains("style=\"opacity:0\""), "{f_late}");

        // Motion along quadratic curve with keyPoints="0;0;1;1" and keyTimes="0;0.25;0.5;1":
        // At t=3s (0.125) still at start (100,50). At t=9s (0.375) halfway along Q(100,50;200,0;300,50) -> (200,25).
        // At t=18s (0.75) held at end (300,50).
        let m_start = plan.render_at(3.0).unwrap();
        let m_mid = plan.render_at(9.0).unwrap();
        let m_end = plan.render_at(18.0).unwrap();
        assert!(m_start.contains("translate(100.000,50.000)"), "{m_start}");
        assert!(m_mid.contains("translate(200.000,25"), "{m_mid}");
        assert!(m_end.contains("translate(300.000,50.000)"), "{m_end}");

        // Discrete-only plan next_change_delay_s jumps directly to the next transition.
        let blink = r#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10">
            <rect width="10" height="10">
                <animate attributeName="opacity" dur="1.0s" repeatCount="indefinite"
                    calcMode="discrete" values="1;0" keyTimes="0;0.5"/>
            </rect>
        </svg>"#;
        let bplan = analyze(blink).unwrap();
        let dt = bplan.next_change_delay_s(0.1, STREAM_CONTINUOUS_STEP_S);
        assert!((dt - 0.4).abs() < 0.02, "expected ~0.4s hold, got {dt}");
    }
}
