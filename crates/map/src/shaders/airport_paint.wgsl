// airport_paint.wgsl: the realistic map's painted airport surfaces (`layers::airport_paint`,
// `scene::airport_paint`): runways as quads painted in their own metres (asphalt or concrete,
// rubber in the touchdown zones, ICAO / FAA white markings), the taxiways' yellow centrelines
// (widened to about a pixel) and the hold-short bars. Lit as the ground is (lib/rlight.wgsl).
//
// Every marking is box-filtered over the pixel's footprint (`fwidth` of the metres), so stripes
// do not shimmer and a marking thinner than a pixel fades to its share of it.

//!include lib/rlight.wgsl

const KIND_RUNWAY: u32 = 0u;
const KIND_TAXI: u32 = 1u;
const KIND_HOLD: u32 = 2u;
const KIND_LINE: u32 = 3u;
// `airport_paint::LINE_BORDER_M`
const LINE_BORDER_M: f32 = 0.15;
const PAINT_UP: vec3<f32> = vec3<f32>(0.0, 0.0, 1.0);
// how much of its albedo the paint gives back at night (the port's own: retro-reflective beads)
const PAINT_NIGHT_GLOW: f32 = 0.02;

struct PaintIn {
    @location(0) pos: vec2<f32>,
    @location(1) across: vec2<f32>,
    @location(2) st: vec2<f32>,
    @location(3) dims: vec4<f32>,
    @location(4) code: vec2<u32>,
}

struct PaintOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) eye: vec3<f32>,
    @location(1) sun: vec3<f32>,
    @location(2) t: vec2<f32>,
    @location(3) c: vec2<f32>,
    @location(4) st: vec2<f32>,
    @location(5) @interpolate(flat) dims: vec4<f32>,
    @location(6) @interpolate(flat) code: vec2<u32>,
}

@vertex
fn vs_paint(v: PaintIn) -> PaintOut {
    var pos = v.pos;
    var st = v.st;
    if ((v.code.x & 15u) == KIND_TAXI || (v.code.x & 15u) == KIND_LINE) {
        // a line: its own half width, or about 0.6 px at this end, whichever is more
        let p0 = project_local(vec3<f32>(pos, 0.0));
        let p1 = project_local(vec3<f32>(pos + v.across, 0.0));
        let size = globals.viewport.xy * globals.viewport.z;
        let px_per_m = length((p1.clip.xy / p1.clip.w - p0.clip.xy / p0.clip.w) * 0.5 * size);
        let half = max(v.dims.x, 0.6 / max(px_per_m, 1e-6));
        pos = pos + v.across * (v.st.y * half);
        st = vec2<f32>(v.st.x, v.st.y * half);
    }
    let p = project_local(vec3<f32>(pos, 0.0));
    let rl = rl_vertex(p.rel, rl_mercator(local_offset(pos)));
    var out: PaintOut;
    out.clip = p.clip;
    out.eye = rl.eye;
    out.sun = rl.sun;
    out.t = rl.t;
    out.c = rl.c;
    out.st = st;
    out.dims = v.dims;
    out.code = v.code;
    return out;
}

// ------------------------------------------------------------------ coverage

// how much of a pixel `w` wide at `x` lies in [a, b]
fn cover(x: f32, w: f32, a: f32, b: f32) -> f32 {
    return clamp((min(x + 0.5 * w, b) - max(x - 0.5 * w, a)) / w, 0.0, 1.0);
}

// the integral of a square wave that is 1 on [kp, kp + d)
fn wave(x: f32, p: f32, d: f32) -> f32 {
    let k = floor(x / p);
    return k * d + clamp(x - k * p, 0.0, d);
}

// how much of a pixel `w` wide at `x` lies on dashes `d` long every `p`, from 0, within [a, b]
fn dashes(x: f32, w: f32, p: f32, d: f32, a: f32, b: f32) -> f32 {
    let lo = max(x - 0.5 * w, a);
    let hi = min(x + 0.5 * w, b);
    if (hi <= lo) {
        return 0.0;
    }
    return (wave(hi, p, d) - wave(lo, p, d)) / w;
}

// ------------------------------------------------------------------ the designators' glyphs

// Strokes of the digits 0–9 and L, C, R in a cell 1 wide and 2 tall (y up), ten at most each.
// (constants, not private variables: those are copied anew for every dot)
const GLYPHS = array<vec4<f32>, 130>(
    // 0
    vec4<f32>(0.30, 0.00, 0.70, 0.00), vec4<f32>(0.70, 0.00, 1.00, 0.35), vec4<f32>(1.00, 0.35, 1.00, 1.65), vec4<f32>(1.00, 1.65, 0.70, 2.00), vec4<f32>(0.70, 2.00, 0.30, 2.00), vec4<f32>(0.30, 2.00, 0.00, 1.65), vec4<f32>(0.00, 1.65, 0.00, 0.35), vec4<f32>(0.00, 0.35, 0.30, 0.00), vec4<f32>(0.0), vec4<f32>(0.0),
    // 1
    vec4<f32>(0.55, 0.00, 0.55, 2.00), vec4<f32>(0.55, 2.00, 0.15, 1.60), vec4<f32>(0.0), vec4<f32>(0.0), vec4<f32>(0.0), vec4<f32>(0.0), vec4<f32>(0.0), vec4<f32>(0.0), vec4<f32>(0.0), vec4<f32>(0.0),
    // 2
    vec4<f32>(0.00, 1.65, 0.30, 2.00), vec4<f32>(0.30, 2.00, 0.70, 2.00), vec4<f32>(0.70, 2.00, 1.00, 1.65), vec4<f32>(1.00, 1.65, 1.00, 1.30), vec4<f32>(1.00, 1.30, 0.00, 0.00), vec4<f32>(0.00, 0.00, 1.00, 0.00), vec4<f32>(0.0), vec4<f32>(0.0), vec4<f32>(0.0), vec4<f32>(0.0),
    // 3
    vec4<f32>(0.00, 1.70, 0.30, 2.00), vec4<f32>(0.30, 2.00, 0.70, 2.00), vec4<f32>(0.70, 2.00, 1.00, 1.70), vec4<f32>(1.00, 1.70, 1.00, 0.30), vec4<f32>(1.00, 0.30, 0.70, 0.00), vec4<f32>(0.70, 0.00, 0.30, 0.00), vec4<f32>(0.30, 0.00, 0.00, 0.30), vec4<f32>(0.35, 1.05, 1.00, 1.05), vec4<f32>(0.0), vec4<f32>(0.0),
    // 4
    vec4<f32>(0.75, 0.00, 0.75, 2.00), vec4<f32>(0.75, 2.00, 0.00, 0.60), vec4<f32>(0.00, 0.60, 1.00, 0.60), vec4<f32>(0.0), vec4<f32>(0.0), vec4<f32>(0.0), vec4<f32>(0.0), vec4<f32>(0.0), vec4<f32>(0.0), vec4<f32>(0.0),
    // 5
    vec4<f32>(1.00, 2.00, 0.00, 2.00), vec4<f32>(0.00, 2.00, 0.00, 1.15), vec4<f32>(0.00, 1.15, 0.70, 1.15), vec4<f32>(0.70, 1.15, 1.00, 0.85), vec4<f32>(1.00, 0.85, 1.00, 0.30), vec4<f32>(1.00, 0.30, 0.70, 0.00), vec4<f32>(0.70, 0.00, 0.00, 0.00), vec4<f32>(0.0), vec4<f32>(0.0), vec4<f32>(0.0),
    // 6
    vec4<f32>(0.90, 2.00, 0.30, 2.00), vec4<f32>(0.30, 2.00, 0.00, 1.70), vec4<f32>(0.00, 1.70, 0.00, 0.30), vec4<f32>(0.00, 0.30, 0.30, 0.00), vec4<f32>(0.30, 0.00, 0.70, 0.00), vec4<f32>(0.70, 0.00, 1.00, 0.30), vec4<f32>(1.00, 0.30, 1.00, 0.80), vec4<f32>(1.00, 0.80, 0.70, 1.10), vec4<f32>(0.70, 1.10, 0.00, 1.10), vec4<f32>(0.0),
    // 7
    vec4<f32>(0.00, 2.00, 1.00, 2.00), vec4<f32>(1.00, 2.00, 0.30, 0.00), vec4<f32>(0.0), vec4<f32>(0.0), vec4<f32>(0.0), vec4<f32>(0.0), vec4<f32>(0.0), vec4<f32>(0.0), vec4<f32>(0.0), vec4<f32>(0.0),
    // 8
    vec4<f32>(0.30, 0.00, 0.70, 0.00), vec4<f32>(0.70, 0.00, 1.00, 0.30), vec4<f32>(1.00, 0.30, 1.00, 1.70), vec4<f32>(1.00, 1.70, 0.70, 2.00), vec4<f32>(0.70, 2.00, 0.30, 2.00), vec4<f32>(0.30, 2.00, 0.00, 1.70), vec4<f32>(0.00, 1.70, 0.00, 0.30), vec4<f32>(0.00, 0.30, 0.30, 0.00), vec4<f32>(0.00, 1.05, 1.00, 1.05), vec4<f32>(0.0),
    // 9
    vec4<f32>(0.10, 0.00, 0.70, 0.00), vec4<f32>(0.70, 0.00, 1.00, 0.30), vec4<f32>(1.00, 0.30, 1.00, 1.70), vec4<f32>(1.00, 1.70, 0.70, 2.00), vec4<f32>(0.70, 2.00, 0.30, 2.00), vec4<f32>(0.30, 2.00, 0.00, 1.70), vec4<f32>(0.00, 1.70, 0.00, 1.20), vec4<f32>(0.00, 1.20, 0.30, 0.90), vec4<f32>(0.30, 0.90, 1.00, 0.90), vec4<f32>(0.0),
    // L
    vec4<f32>(0.00, 2.00, 0.00, 0.00), vec4<f32>(0.00, 0.00, 1.00, 0.00), vec4<f32>(0.0), vec4<f32>(0.0), vec4<f32>(0.0), vec4<f32>(0.0), vec4<f32>(0.0), vec4<f32>(0.0), vec4<f32>(0.0), vec4<f32>(0.0),
    // C
    vec4<f32>(1.00, 1.70, 0.70, 2.00), vec4<f32>(0.70, 2.00, 0.30, 2.00), vec4<f32>(0.30, 2.00, 0.00, 1.70), vec4<f32>(0.00, 1.70, 0.00, 0.30), vec4<f32>(0.00, 0.30, 0.30, 0.00), vec4<f32>(0.30, 0.00, 0.70, 0.00), vec4<f32>(0.70, 0.00, 1.00, 0.30), vec4<f32>(0.0), vec4<f32>(0.0), vec4<f32>(0.0),
    // R
    vec4<f32>(0.00, 0.00, 0.00, 2.00), vec4<f32>(0.00, 2.00, 0.70, 2.00), vec4<f32>(0.70, 2.00, 1.00, 1.70), vec4<f32>(1.00, 1.70, 1.00, 1.30), vec4<f32>(1.00, 1.30, 0.70, 1.00), vec4<f32>(0.70, 1.00, 0.00, 1.00), vec4<f32>(0.45, 1.00, 1.00, 0.00), vec4<f32>(0.0), vec4<f32>(0.0), vec4<f32>(0.0),
);
const GLYPH_STROKES = array<u32, 13>(8u, 2u, 6u, 8u, 3u, 7u, 9u, 2u, 9u, 9u, 2u, 7u, 7u);

// distance from `p` to the segment a–b
fn to_segment(p: vec2<f32>, a: vec2<f32>, b: vec2<f32>) -> f32 {
    let ab = b - a;
    let h = clamp(dot(p - a, ab) / max(dot(ab, ab), 1e-6), 0.0, 1.0);
    return length(p - a - ab * h);
}

// how much of a pixel `w` wide at `p` (metres from the cell's bottom left) glyph `g` covers in a
// cell `size` big with strokes `stroke` wide
fn glyph(g: u32, p: vec2<f32>, size: vec2<f32>, stroke: f32, w: f32) -> f32 {
    let margin = 0.5 * stroke + w;
    if (p.x < -margin || p.y < -margin || p.x > size.x + margin || p.y > size.y + margin) {
        return 0.0;
    }
    let inner = size - vec2<f32>(stroke);
    let scale = vec2<f32>(inner.x, 0.5 * inner.y);
    let q = p - vec2<f32>(0.5 * stroke);
    var d = 1e9;
    for (var i = 0u; i < GLYPH_STROKES[g]; i++) {
        let s = GLYPHS[g * 10u + i];
        d = min(d, to_segment(q, s.xy * scale, s.zw * scale));
    }
    return clamp(0.5 - (d - 0.5 * stroke) / w, 0.0, 1.0) * min(1.0, stroke / w);
}

// ------------------------------------------------------------------ the runway

// How much white paint covers a point `a` metres past an end's landing threshold (negative before
// it), `t` right of the centreline seen from its approach, `from_end` from the runway's end;
// `w` the pixel's footprint along and across.
fn end_marks(a: f32, t: f32, from_end: f32, w: vec2<f32>, dims: vec4<f32>, disp: f32, stripes: u32, ident: u32) -> f32 {
    let width = dims.y;
    let half = 0.5 * width;
    let at = abs(t);
    let lda = dims.x - disp;
    var m = 0.0;
    // threshold stripes: 30 m from 6 m in, spread over the width but 3 m each side, a double gap
    // at the centreline
    let n = f32(stripes);
    let b = max(half - 3.0, 1.0) / n;
    m = max(m, cover(a, w.x, 6.0, 36.0) * dashes(at - b, w.y, 2.0 * b, b, 0.0, half - 3.0 - b));
    // the designator: the letter 12 m past the stripes, the number past it, upright on the approach
    let scale = clamp(width / 30.0, 0.4, 1.0);
    let size = vec2<f32>(6.0, 18.0) * scale;
    let stroke = 1.5 * scale;
    let fw = max(w.x, w.y);
    var y = a - 48.0;
    let letter = (ident >> 8u) & 15u;
    if (letter > 0u && letter < 4u) {
        m = max(m, glyph(9u + letter, vec2<f32>(t + 0.5 * size.x, y), size, stroke, fw));
        y -= size.y + 6.0 * scale;
    }
    let d0 = ident & 15u;
    let d1 = (ident >> 4u) & 15u;
    if (d0 < 10u) {
        if (d1 < 10u) {
            let gap = 3.0 * scale;
            m = max(m, glyph(d0, vec2<f32>(t + size.x + 0.5 * gap, y), size, stroke, fw));
            m = max(m, glyph(d1, vec2<f32>(t - 0.5 * gap, y), size, stroke, fw));
        } else {
            m = max(m, glyph(d0, vec2<f32>(t + 0.5 * size.x, y), size, stroke, fw));
        }
    }
    // the aiming point and the touchdown zone, by the distance left to land on
    var aim = 400.0;
    var aim_len = 60.0;
    if (lda < 800.0) {
        aim = 150.0;
        aim_len = 30.0;
    } else if (lda < 1200.0) {
        aim = 250.0;
        aim_len = 45.0;
    } else if (lda < 2400.0) {
        aim = 300.0;
        aim_len = 45.0;
    }
    let inner = clamp(0.2 * width, 3.0, 11.0);
    let aim_w = clamp(0.2 * width, 3.0, 10.0);
    if (width >= 23.0 && lda >= 800.0) {
        m = max(m, cover(a, w.x, aim, aim + aim_len) * cover(at, w.y, inner, inner + aim_w));
    }
    var pairs = 6;
    if (lda < 900.0) {
        pairs = 1;
    } else if (lda < 1200.0) {
        pairs = 2;
    } else if (lda < 1500.0) {
        pairs = 3;
    } else if (lda < 2400.0) {
        pairs = 4;
    }
    if (width >= 23.0) {
        for (var k = 1; k <= pairs; k++) {
            let at_k = 150.0 * f32(k);
            if (at_k + 22.5 > aim - 50.0 && at_k < aim + aim_len + 50.0) {
                continue;
            }
            let bars = f32(select(select(1, 2, k <= 4), 3, k <= 2));
            m = max(m, cover(a, w.x, at_k, at_k + 22.5) * dashes(at - inner, w.y, 3.3, 1.8, 0.0, bars * 3.3 - 1.5));
        }
    }
    // a displaced threshold: a bar across it, arrows along the centreline before it
    if (disp > 0.0) {
        m = max(m, cover(a, w.x, -3.0, 0.0) * cover(at, w.y, 0.0, half - 1.0));
        let back = -(a + 8.0);
        if (back > 0.0 && from_end > 10.0) {
            let u = back - 60.0 * floor(back / 60.0);
            // the head, then the shaft
            let head = clamp(0.5 - (at - 2.5 * u / 12.0) / w.y, 0.0, 1.0) * cover(u, w.x, 0.0, 12.0);
            let shaft = cover(u, w.x, 12.0, 40.0) * cover(at, w.y, 0.0, 0.45);
            m = max(m, max(head, shaft));
        }
    }
    return m;
}

// The runway's albedo (linear) at `st`.
fn runway(st: vec2<f32>, w: vec2<f32>, dims: vec4<f32>, code: vec2<u32>) -> vec3<f32> {
    let length = dims.x;
    let width = dims.y;
    let half = 0.5 * width;
    let s = st.x;
    let t = st.y;
    let concrete = ((code.x >> 4u) & 1u) == 1u;
    let stripes = (code.x >> 8u) & 255u;
    // which end's markings: the nearer one's, seen from its approach
    let second = s > 0.5 * length;
    let from_end = select(s, length - s, second);
    let tt = select(t, -t, second);
    let disp = select(dims.z, dims.w, second);
    let ident = select(code.y & 4095u, (code.y >> 12u) & 4095u, second);
    let a = from_end - disp;

    // the surface: asphalt or concrete, blotched over tens of metres, grainier close in
    var base = select(vec3<f32>(0.016, 0.017, 0.019), vec3<f32>(0.22, 0.215, 0.20), concrete);
    let fine = 1.0 - smoothstep(0.6, 2.5, max(w.x, w.y));
    let blotch = rl_noise(vec2<f32>(s, t) / 480.0, 16.0);
    let grain = rl_noise(vec2<f32>(s, t) / 64.0, 32.0);
    base *= 0.88 + 0.24 * blotch + fine * 0.14 * (grain - 0.5);
    // concrete's slabs: joints every 5 m across, 6 m along
    if (concrete) {
        let joints = max(dashes(abs(t), w.y, 5.0, 0.15, 0.0, half), dashes(s, w.x, 6.0, 0.15, 0.0, length));
        base *= 1.0 - 0.25 * joints;
    }
    // rubber: dark along the wheels' tracks where aircraft touch down, a little all down the middle
    let tracks = smoothstep(0.5, 2.5, abs(tt)) * (1.0 - smoothstep(6.0, 10.0, abs(tt)));
    let streaks = rl_noise(vec2<f32>(s / 2400.0, t / 24.0), 20.0);
    let zone = smoothstep(-30.0, 80.0, a) * (1.0 - smoothstep(250.0, 900.0, a));
    let middle = 1.0 - smoothstep(4.0, 12.0, abs(t));
    let rubber = clamp(zone * (0.3 + 0.7 * tracks) * (0.35 + 0.65 * streaks) + 0.25 * middle, 0.0, 1.0);
    base = mix(base, vec3<f32>(0.005, 0.005, 0.006), rubber * select(0.75, 0.6, concrete));

    // the markings: the near end's, the centreline between the designators, the edges
    var m = end_marks(a, tt, from_end, w, dims, disp, stripes, ident);
    let scale = clamp(width / 30.0, 0.4, 1.0);
    let past = 48.0 + 42.0 * scale + 12.0;
    let c0 = dims.z + past;
    let c1 = length - dims.w - past;
    let cw = select(0.45, 0.9, width >= 30.0);
    m = max(m, dashes(s - c0, w.x, 50.0, 30.0, 0.0, c1 - c0) * cover(t, w.y, -0.5 * cw, 0.5 * cw));
    if (width >= 30.0) {
        m = max(m, cover(abs(t), w.y, half - 0.9, half));
    }
    let wear = 0.82 + 0.18 * rl_noise(vec2<f32>(s, t) / 96.0, 48.0);
    let white = vec3<f32>(0.60) * wear;
    return mix(base, white, m * (1.0 - 0.65 * rubber));
}

// ------------------------------------------------------------------ the fragment

// ------------------------------------------------------------------ X-Plane's lines

// How much of a pixel a line's paint covers, `x` along it and `y` right of it (metres), `half` its
// half width without its border, dashed `dash.y` in every `dash.x` (`airport_paint`'s patterns).
fn line_paint(pattern: u32, x: f32, y: f32, w: vec2<f32>, half: f32, dash: vec2<f32>) -> f32 {
    var on = 1.0;
    if (dash.x > 0.0) {
        on = dashes(x, w.x, dash.x, dash.y, -1.0, 1e6);
    }
    switch pattern {
        // two lines, a third of it each
        case 1u: { return (cover(y, w.y, -half, -half / 3.0) + cover(y, w.y, half / 3.0, half)) * on; }
        // a runway's holding position
        case 2u: {
            return (cover(y, w.y, -1.05, -0.75) + cover(y, w.y, -0.45, -0.15)) * on + cover(y, w.y, 0.15, 0.45) + cover(y, w.y, 0.75, 1.05);
        }
        // another holding position
        case 3u: { return cover(y, w.y, -0.45, -0.15) * on + cover(y, w.y, 0.15, 0.45); }
        // a ladder: its two sides, its rungs
        case 4u: { return max(cover(y, w.y, -half, -half + 0.3) + cover(y, w.y, half - 0.3, half), cover(y, w.y, -half, half) * on); }
        // a chequerboard: two rows, one a dash behind the other
        case 5u: { return cover(y, w.y, -half, 0.0) * on + cover(y, w.y, 0.0, half) * (1.0 - on); }
        // a line between two dashed ones
        case 6u: { return cover(y, w.y, -0.15, 0.15) + (cover(y, w.y, -half, -half + 0.15) + cover(y, w.y, half - 0.15, half)) * on; }
        default: { return cover(y, w.y, -half, half) * on; }
    }
}

@fragment
fn fs_paint(g: PaintOut) -> @location(0) vec4<f32> {
    // (derivatives first, in uniform control flow)
    let w = max(fwidth(g.st), vec2<f32>(1e-4));
    let rl = RlVary(g.eye, g.sun, g.t, g.c);
    let kind = g.code.x & 15u;
    let yellow = vec3<f32>(0.60, 0.36, 0.02);
    var albedo: vec3<f32>;
    var alpha = 1.0;
    if (kind == KIND_TAXI) {
        // as wide as drawn (at least a pixel), fainter the thinner it truly is
        let half = max(g.dims.x, 0.5 * w.y);
        alpha = cover(g.st.y, w.y, -half, half) * clamp(2.0 * g.dims.x / w.y, 0.6, 1.0);
        albedo = yellow;
    } else if (kind == KIND_HOLD) {
        // four lines along the runway: dashed on its side, solid on the taxiway's
        let y = g.st.y;
        let x = g.st.x + g.dims.x;
        let dashed = dashes(x, w.x, 1.8, 0.9, 0.0, 2.0 * g.dims.x);
        let near = max(cover(y, w.y, -1.05, -0.75), cover(y, w.y, -0.45, -0.15)) * dashed;
        let far = max(cover(y, w.y, 0.15, 0.45), cover(y, w.y, 0.75, 1.05));
        alpha = max(near, far);
        albedo = yellow;
    } else if (kind == KIND_LINE) {
        let border = select(0.0, LINE_BORDER_M, ((g.code.x >> 12u) & 1u) == 1u);
        let paint = min(line_paint((g.code.x >> 4u) & 15u, g.st.x, g.st.y, w, g.dims.x - border, g.dims.yz), 1.0);
        let colour = (g.code.x >> 8u) & 15u;
        albedo = select(select(yellow, vec3<f32>(0.62), colour == 1u), vec3<f32>(0.42, 0.02, 0.02), colour == 2u);
        alpha = paint;
        if (border > 0.0) {
            // (black round it, seen where the concrete is light)
            alpha = max(paint, 0.85 * cover(g.st.y, w.y, -g.dims.x, g.dims.x));
            albedo *= paint / max(alpha, 1e-3);
        }
    } else {
        albedo = runway(g.st, w, g.dims, g.code);
    }
    if (alpha <= 0.0) {
        discard;
    }
    // rain darkens it and makes it shine; falling snow lies on it a little (what has lain is cleared)
    let v = normalize(rl.eye);
    albedo = mix(albedo, vec3<f32>(0.75, 0.77, 0.8), 0.3 * rlight.tone.z);
    albedo *= 1.0 - 0.45 * rlight.wet;
    let rough = mix(0.85, 0.15, rlight.wet * (1.0 - rlight.tone.z));
    var lit = rl_shade(rl, albedo, PAINT_UP, v, rough, 0.0, 1.0, rl_sun_visible(rl), mix(0.2, 1.0, rlight.wet));
    // at night the paint (its beads: retro-reflective) keeps a faint light of its own, so the
    // field's layout reads before its lights are on; not the bare runway between the markings
    let paint = select(smoothstep(0.3, 0.5, dot(albedo, vec3<f32>(0.2126, 0.7152, 0.0722))), 1.0, kind != KIND_RUNWAY);
    lit += albedo * paint * PAINT_NIGHT_GLOW * rlight.night;
    return vec4<f32>(rl_display(rl_aerial(rl, lit)), alpha);
}
