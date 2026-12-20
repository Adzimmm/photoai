//! The pixel side of [`super`]: cutting an enlarged picture into tiles, and laying the sharper tiles back over it.

/// An RGB picture, 0 to 1.
#[derive(Clone)]
pub struct Img {
    pub w: usize,
    pub h: usize,
    pub px: Vec<[f32; 3]>,
}

/// A tile of the enlarged picture: `x`, `y` and its size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tile {
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
}

/// The overlap two tiles blend over.
const OVERLAP: usize = 128;
/// The longest side of a tile: ChatGPT answers with about 1250 × 1250.
const TILE: usize = 1200;

/// Equal tiles covering `w` × `h`, overlapping by at least [`OVERLAP`].
pub fn tiles(w: usize, h: usize) -> Vec<Tile> {
    let along = |len: usize| -> (usize, Vec<usize>) {
        if len <= TILE {
            return (len, vec![0]);
        }
        let n = (len - OVERLAP).div_ceil(TILE - OVERLAP);
        let size = (len + (n - 1) * OVERLAP).div_ceil(n);
        (size, (0..n).map(|i| i * (len - size) / (n - 1)).collect())
    };
    let ((tw, xs), (th, ys)) = (along(w), along(h));
    ys.iter().flat_map(|&y| xs.iter().map(move |&x| Tile { x, y, w: tw, h: th })).collect()
}

impl Img {
    pub fn crop(&self, t: Tile) -> Img {
        let px = (t.y..t.y + t.h).flat_map(|y| self.px[y * self.w + t.x..y * self.w + t.x + t.w].iter().copied()).collect();
        Img { w: t.w, h: t.h, px }
    }

    /// Resampled with a Catmull-Rom kernel, widened where it shrinks.
    pub fn resize(&self, w: usize, h: usize) -> Img {
        if (w, h) == (self.w, self.h) {
            return self.clone();
        }
        let wide = resample_rows(&self.px, self.w, self.h, w);
        let turned = resample_rows(&transpose(&wide, w, self.h), self.h, w, h);
        Img { w, h, px: transpose(&turned, h, w).into_iter().map(|p| p.map(|c| c.clamp(0.0, 1.0))).collect() }
    }

    fn blur(&self, sigma: f32) -> Img {
        // three box passes each way: close to a Gaussian, at a cost that does not grow with sigma
        let r = ((sigma * sigma * 4.0 + 1.0).sqrt() / 2.0 - 0.5).round().max(1.0) as usize;
        let mut px = self.px.clone();
        for _ in 0..3 {
            px = box_rows(&px, self.w, r);
        }
        let mut px = transpose(&px, self.w, self.h);
        for _ in 0..3 {
            px = box_rows(&px, self.h, r);
        }
        Img { w: self.w, h: self.h, px: transpose(&px, self.h, self.w) }
    }
}

fn transpose(px: &[[f32; 3]], w: usize, h: usize) -> Vec<[f32; 3]> {
    (0..w).flat_map(|x| (0..h).map(move |y| px[y * w + x])).collect()
}

fn box_rows(px: &[[f32; 3]], w: usize, r: usize) -> Vec<[f32; 3]> {
    let n = (2 * r + 1) as f32;
    let mut out = Vec::with_capacity(px.len());
    for row in px.chunks(w) {
        let at = |i: isize| row[i.clamp(0, w as isize - 1) as usize];
        let mut sum = [0.0f32; 3];
        for i in -(r as isize)..=r as isize {
            let p = at(i);
            (0..3).for_each(|c| sum[c] += p[c]);
        }
        for x in 0..w as isize {
            out.push(sum.map(|s| s / n));
            let (a, b) = (at(x + r as isize + 1), at(x - r as isize));
            (0..3).for_each(|c| sum[c] += a[c] - b[c]);
        }
    }
    out
}

fn resample_rows(px: &[[f32; 3]], w: usize, h: usize, to: usize) -> Vec<[f32; 3]> {
    let scale = w as f32 / to as f32;
    let wide = scale.max(1.0);
    let kernel = |x: f32| {
        let x = x.abs();
        if x < 1.0 {
            1.5 * x * x * x - 2.5 * x * x + 1.0
        } else if x < 2.0 {
            -0.5 * x * x * x + 2.5 * x * x - 4.0 * x + 2.0
        } else {
            0.0
        }
    };
    let weights: Vec<(isize, Vec<f32>)> = (0..to)
        .map(|x| {
            let c = (x as f32 + 0.5) * scale - 0.5;
            let (a, b) = ((c - 2.0 * wide).ceil() as isize, (c + 2.0 * wide).floor() as isize);
            let k: Vec<f32> = (a..=b).map(|i| kernel((i as f32 - c) / wide)).collect();
            let sum: f32 = k.iter().sum();
            (a, k.into_iter().map(|v| v / sum).collect())
        })
        .collect();
    let mut out = Vec::with_capacity(to * h);
    for row in px.chunks(w) {
        for (a, k) in &weights {
            let mut p = [0.0f32; 3];
            for (i, v) in k.iter().enumerate() {
                let q = row[(a + i as isize).clamp(0, w as isize - 1) as usize];
                (0..3).for_each(|c| p[c] += q[c] * v);
            }
            out.push(p);
        }
    }
    out
}

fn luma(p: &[f32; 3]) -> f32 {
    0.3 * p[0] + 0.59 * p[1] + 0.11 * p[2]
}

/// ChatGPT's sharper version of `base` (a tile, both the same size), laid back over it: its fine detail on the base's
/// own colours and shapes. ChatGPT moves things by a few pixels, so the detail is first moved back, block by block; and
/// where it drew something else, the base stays.
pub fn merge(base: &Img, made: &Img, scale: f32) -> Img {
    let (w, h) = (base.w, base.h);
    let sigma = (scale * 0.9).max(1.2);
    let low_base = base.blur(sigma);
    let moved = align(&low_base, &made.blur(sigma), made);
    let low_made = moved.blur(sigma);
    // what still differs once the colour drift of the neighbourhood is out
    let drift = Img { w, h, px: low_made.px.iter().zip(&low_base.px).map(|(a, b)| [a[0] - b[0], a[1] - b[1], a[2] - b[2]]).collect() };
    let even = drift.blur(sigma * 8.0);
    let wrong = Img {
        w,
        h,
        px: drift
            .px
            .iter()
            .zip(&even.px)
            .map(|(d, e)| {
                let v = (0..3).map(|c| (d[c] - e[c]).abs()).fold(0.0, f32::max);
                [v; 3]
            })
            .collect(),
    }
    .blur(sigma * 1.5);
    let px = (0..w * h)
        .map(|i| {
            let t = ((wrong.px[i][0] - 0.03) / 0.07).clamp(0.0, 1.0);
            let keep = 1.0 - t * t * (3.0 - 2.0 * t);
            let (b, lb, m, lm) = (&base.px[i], &low_base.px[i], &moved.px[i], &low_made.px[i]);
            std::array::from_fn(|c| (lb[c] + (m[c] - lm[c]) * keep + (b[c] - lb[c]) * (1.0 - keep)).clamp(0.0, 1.0))
        })
        .collect();
    Img { w, h, px }
}

/// `made` with its colours brought to `source`'s where they meet: ChatGPT shifts the whole picture's colours a little,
/// which would show as an edge around the new part. The shift is read where the picture was to stay (`mask` is 0) and
/// carried into the new part, closely at its edge and broadly further in. All three have the same size.
pub fn match_colors(source: &Img, made: &Img, mask: &[f32]) -> Img {
    let (w, h) = (made.w, made.h);
    // a big difference is something redrawn, not a shift
    let known: Vec<f32> = (0..w * h)
        .map(|i| {
            let d = (0..3).map(|c| (source.px[i][c] - made.px[i][c]).abs()).fold(0.0, f32::max);
            if mask[i] < 0.02 && d < 0.15 { 1.0 } else { 0.0 }
        })
        .collect();
    let shift = Img { w, h, px: (0..w * h).map(|i| std::array::from_fn(|c| (source.px[i][c] - made.px[i][c]) * known[i])).collect() };
    let known = Img { w, h, px: known.into_iter().map(|k| [k; 3]).collect() };
    let mut out = vec![[0.0f32; 3]; w * h];
    let side = w.max(h) as f32;
    for part in [0.2, 0.06, 0.02, 0.006] {
        let sigma = (side * part).max(1.5);
        let (s, k) = (shift.blur(sigma), known.blur(sigma));
        for (o, (s, k)) in out.iter_mut().zip(s.px.iter().zip(&k.px)) {
            let t = (k[0] * 2.5).clamp(0.0, 1.0);
            if t > 0.001 {
                (0..3).for_each(|c| o[c] += (s[c] / k[0] - o[c]) * t);
            }
        }
    }
    Img { w, h, px: made.px.iter().zip(&out).map(|(m, o)| std::array::from_fn(|c| (m[c] + o[c]).clamp(0.0, 1.0))).collect() }
}

/// `made` with what it kept of `source` moved back to its place: ChatGPT shifts and stretches the whole picture a
/// little, which breaks lines where the new part (`mask`) meets the old. The movement is read where the picture was to
/// stay: first of the picture as a whole, which the new part follows, then closely at the edge, fading out further in.
pub fn register(source: &Img, made: &Img, mask: &[f32]) -> Img {
    // the movement is smooth: a smaller picture shows it as well
    let k = (768.0 / made.w.max(made.h) as f32).min(1.0);
    let (w, h) = (((made.w as f32 * k) as usize).max(8), ((made.h as f32 * k) as usize).max(8));
    let (src, small) = (source.resize(w, h), made.resize(w, h));
    let cover = Img { w: made.w, h: made.h, px: mask.iter().map(|m| [*m; 3]).collect() }.resize(w, h);
    let known: Vec<f32> = cover.px.iter().map(|m| if m[0] < 0.02 { 1.0 } else { 0.0 }).collect();
    let mut flow = vec![[0.0f32; 2]; w * h];
    let error = |flow: &[[f32; 2]]| -> f32 {
        let s = Step::new(&src, &small, &known, flow, 2.0);
        s.off.iter().zip(&s.weight).map(|(r, k)| r.iter().map(|v| v.abs().min(0.2)).sum::<f32>() * k.min(1.0)).sum()
    };
    let before = error(&flow);

    // the whole picture: a shift, stretch and turn, in coordinates from -1 to 1
    for sigma in [10.0, 5.0, 2.5, 1.5] {
        for _ in 0..5 {
            let s = Step::new(&src, &small, &known, &flow, sigma);
            let (mut m, mut v) = ([[0.0f64; 6]; 6], [0.0f64; 6]);
            for i in 0..w * h {
                let at = [1.0, (i % w) as f32 / w as f32 * 2.0 - 1.0, (i / w) as f32 / h as f32 * 2.0 - 1.0];
                for c in 0..3 {
                    let g: [f32; 6] = std::array::from_fn(|j| at[j % 3] * if j < 3 { s.dx[i][c] } else { s.dy[i][c] });
                    for a in 0..6 {
                        let ga = f64::from(g[a] * s.weight[i]);
                        v[a] += ga * f64::from(s.off[i][c]);
                        (0..6).for_each(|b| m[a][b] += ga * f64::from(g[b]));
                    }
                }
            }
            let most = (0..6).map(|a| m[a][a]).fold(1e-9, f64::max);
            (0..6).for_each(|a| m[a][a] += most * 1e-3); // where nothing shows the movement, none
            let Some(u) = solve(m, v) else { break };
            for (i, f) in flow.iter_mut().enumerate() {
                let at = [1.0, (i % w) as f64 / w as f64 * 2.0 - 1.0, (i / w) as f64 / h as f64 * 2.0 - 1.0];
                (0..2).for_each(|d| f[d] += (0..3).map(|j| at[j] * u[d * 3 + j]).sum::<f64>() as f32);
            }
        }
    }
    let far = w.max(h) as f32 * 0.1;
    if flow.iter().any(|f| !(f[0].abs() < far && f[1].abs() < far)) {
        flow.fill([0.0; 2]); // it redrew the picture: there is nothing to follow
    }

    // what is left, place by place
    for (sigma, reach) in [(4.0, 28.0), (2.5, 18.0), (1.5, 12.0)] {
        for _ in 0..4 {
            let s = Step::new(&src, &small, &known, &flow, sigma);
            let sum = |f: &dyn Fn(usize, usize) -> f32, i: usize| (0..3).map(|c| f(i, c)).sum::<f32>() * s.weight[i];
            let tensor = Img {
                w,
                h,
                px: (0..w * h)
                    .map(|i| [sum(&|i, c| s.dx[i][c] * s.dx[i][c], i), sum(&|i, c| s.dx[i][c] * s.dy[i][c], i), sum(&|i, c| s.dy[i][c] * s.dy[i][c], i)])
                    .collect(),
            }
            .blur(reach);
            let pull =
                Img { w, h, px: (0..w * h).map(|i| [sum(&|i, c| s.dx[i][c] * s.off[i][c], i), sum(&|i, c| s.dy[i][c] * s.off[i][c], i), 0.0]).collect() }
                    .blur(reach);
            let still = tensor.px.iter().map(|t| t[0] + t[2]).sum::<f32>() / (w * h) as f32 * 0.03 + 1e-9;
            let moves = tensor.px.iter().zip(&pull.px).map(|(t, p)| {
                let (a, b, d) = (t[0] + still, t[1], t[2] + still);
                let det = a * d - b * b;
                [((d * p[0] - b * p[1]) / det).clamp(-3.0, 3.0), ((a * p[1] - b * p[0]) / det).clamp(-3.0, 3.0), 0.0]
            });
            let moves = Img { w, h, px: moves.collect() }.blur(reach * 0.3);
            flow.iter_mut().zip(&moves.px).for_each(|(f, m)| (0..2).for_each(|d| f[d] += m[d]));
        }
    }
    if error(&flow) >= before {
        return made.clone();
    }
    let field = Img { w, h, px: flow.iter().map(|f| [f[0], f[1], 0.0]).collect() };
    let (sx, sy) = (made.w as f32 / w as f32, made.h as f32 / h as f32);
    // the movement eases out from the kept picture to the sides: past them there is nothing to show but the last line
    let (mut left, mut top, mut right, mut bottom) = (made.w, made.h, 0, 0);
    for i in (0..mask.len()).filter(|i| mask[*i] < 0.02) {
        let (x, y) = (i % made.w, i / made.w);
        (left, top, right, bottom) = (left.min(x), top.min(y), right.max(x), bottom.max(y));
    }
    let most = |d: usize, k: f32| flow.iter().map(|f| f[d].abs()).fold(0.0, f32::max) * k * 1.5;
    let (mx, my) = (most(0, sx), most(1, sy));
    let (ax, ay) = (
        [(left as f32).max(mx), ((made.w - 1).saturating_sub(right) as f32).max(mx)],
        [(top as f32).max(my), ((made.h - 1).saturating_sub(bottom) as f32).max(my)],
    );
    let px = (0..made.w * made.h).map(|i| {
        let (x, y) = ((i % made.w) as f32, (i / made.w) as f32);
        let f = sample(&field, (x + 0.5) / sx - 0.5, (y + 0.5) / sy - 0.5);
        sample(made, x + ease_out(f[0] * sx, x, made.w, ax), y + ease_out(f[1] * sy, y, made.h, ay))
    });
    Img { w: made.w, h: made.h, px: px.collect() }
}

/// The movement `f` at `x` of a line `n` long, less and less of it over the last `room` before the end it points past, so
/// it never leaves the line. `room` (at the start, at the end) is at least 1.5 times the biggest movement.
fn ease_out(f: f32, x: f32, n: usize, room: [f32; 2]) -> f32 {
    let (left, room) = if f < 0.0 { (x, room[0]) } else { (n as f32 - 1.0 - x, room[1]) };
    let t = (left / room.max(1e-3)).clamp(0.0, 1.0);
    f * t * t * (3.0 - 2.0 * t)
}

/// One look at how `made`, moved by `flow`, still differs from `source`: the difference, its slopes, and how much each
/// pixel counts. Only detail of about `sigma` counts, not a shift in colour.
struct Step {
    off: Vec<[f32; 3]>,
    dx: Vec<[f32; 3]>,
    dy: Vec<[f32; 3]>,
    weight: Vec<f32>,
}

impl Step {
    fn new(source: &Img, made: &Img, known: &[f32], flow: &[[f32; 2]], sigma: f32) -> Step {
        let (w, h) = (made.w, made.h);
        let moved = Img { w, h, px: flow.iter().enumerate().map(|(i, f)| sample(made, (i % w) as f32 + f[0], (i / w) as f32 + f[1])).collect() };
        // where the source is empty, the picture itself stands in
        let whole = Img { w, h, px: (0..w * h).map(|i| if known[i] > 0.5 { source.px[i] } else { moved.px[i] }).collect() };
        let band = |i: &Img| {
            let (near, wide) = (i.blur(sigma), i.blur(sigma * 6.0));
            near.px.iter().zip(&wide.px).map(|(a, b)| std::array::from_fn(|c| a[c] - b[c])).collect::<Vec<[f32; 3]>>()
        };
        let (a, b) = (band(&whole), band(&moved));
        let slope = |i: usize, j: usize, n: f32| -> [f32; 3] { std::array::from_fn(|c| (b[j][c] - b[i][c]) / n) };
        let (mut dx, mut dy) = (Vec::with_capacity(w * h), Vec::with_capacity(w * h));
        for y in 0..h {
            for x in 0..w {
                let (l, r, t, u) = (x.saturating_sub(1), (x + 1).min(w - 1), y.saturating_sub(1), (y + 1).min(h - 1));
                dx.push(slope(y * w + l, y * w + r, (r - l).max(1) as f32));
                dy.push(slope(t * w + x, u * w + x, (u - t).max(1) as f32));
            }
        }
        let off: Vec<[f32; 3]> = a.iter().zip(&b).map(|(a, b)| std::array::from_fn(|c| a[c] - b[c])).collect();
        // a big difference is something redrawn: it says little about the movement
        let weight = off
            .iter()
            .zip(known)
            .map(|(r, k)| {
                let v = r.iter().map(|v| v.abs()).fold(0.0, f32::max) / 0.08;
                k / (1.0 + v * v)
            })
            .collect();
        Step { off, dx, dy, weight }
    }
}

/// `m` · x = `v`, by elimination with pivots.
fn solve(mut m: [[f64; 6]; 6], mut v: [f64; 6]) -> Option<[f64; 6]> {
    for i in 0..6 {
        let p = (i..6).max_by(|a, b| m[*a][i].abs().total_cmp(&m[*b][i].abs()))?;
        if m[p][i].abs() < 1e-12 {
            return None;
        }
        m.swap(i, p);
        v.swap(i, p);
        for r in i + 1..6 {
            let k = m[r][i] / m[i][i];
            let row = m[i];
            (i..6).for_each(|c| m[r][c] -= k * row[c]);
            v[r] -= k * v[i];
        }
    }
    let mut x = [0.0; 6];
    for i in (0..6).rev() {
        x[i] = (v[i] - (i + 1..6).map(|c| m[i][c] * x[c]).sum::<f64>()) / m[i][i];
    }
    Some(x)
}

/// `made` moved onto `base`, block by block (both `low` pictures are blurred alike, for the comparison).
fn align(base: &Img, low: &Img, made: &Img) -> Img {
    const BLOCK: usize = 64;
    let (w, h) = (base.w as isize, base.h as isize);
    let (lb, lm): (Vec<f32>, Vec<f32>) = (base.px.iter().map(luma).collect(), low.px.iter().map(luma).collect());
    // how badly the area around (cx, cy) fits when shifted, level differences aside
    let cost = |cx: isize, cy: isize, r: isize, step: isize, dx: isize, dy: isize| -> f32 {
        let (mut n, mut s, mut ss) = (0.0f32, 0.0f32, 0.0f32);
        let mut y = (cy - r).max(0);
        while y < (cy + r).min(h) {
            let mut x = (cx - r).max(0);
            while x < (cx + r).min(w) {
                let (mx, my) = ((x + dx).clamp(0, w - 1), (y + dy).clamp(0, h - 1));
                let d = lm[(my * w + mx) as usize] - lb[(y * w + x) as usize];
                n += 1.0;
                s += d;
                ss += d * d;
                x += step;
            }
            y += step;
        }
        if n == 0.0 { 0.0 } else { ss / n - (s / n) * (s / n) }
    };
    let search = |cx, cy, r, step, (ox, oy): (isize, isize), reach: isize, by: usize, stay: f32| {
        let mut best = (cost(cx, cy, r, step, ox, oy) * (1.0 - stay), ox, oy);
        for dy in (-reach..=reach).step_by(by) {
            for dx in (-reach..=reach).step_by(by) {
                let c = cost(cx, cy, r, step, ox + dx, oy + dy);
                if c < best.0 {
                    best = (c, ox + dx, oy + dy);
                }
            }
        }
        (best.1, best.2)
    };
    let all = w.max(h);
    let whole = search(w / 2, h / 2, all, 7, (0, 0), 24, 3, 0.0);
    let whole = search(w / 2, h / 2, all, 5, whole, 2, 1, 0.0);
    let (bw, bh) = ((base.w / BLOCK).max(1) + 1, (base.h / BLOCK).max(1) + 1);
    let mut field: Vec<(f32, f32)> = Vec::with_capacity(bw * bh);
    for by in 0..bh {
        for bx in 0..bw {
            let (cx, cy) = ((bx * BLOCK) as isize, (by * BLOCK) as isize);
            let near = search(cx, cy, 72, 4, whole, 12, 3, 0.1);
            let (dx, dy) = search(cx, cy, 72, 3, near, 2, 1, 0.02);
            field.push((dx as f32, dy as f32));
        }
    }
    // the median of each block and its neighbours: one block that matched the wrong thing follows the rest
    let smooth: Vec<(f32, f32)> = (0..bw * bh)
        .map(|i| {
            let (x, y) = (i % bw, i / bw);
            let around: Vec<(f32, f32)> = (y.saturating_sub(1)..(y + 2).min(bh))
                .flat_map(|yy| (x.saturating_sub(1)..(x + 2).min(bw)).map(move |xx| yy * bw + xx))
                .map(|j| field[j])
                .collect();
            let middle = |mut v: Vec<f32>| {
                v.sort_by(f32::total_cmp);
                v[v.len() / 2]
            };
            (middle(around.iter().map(|a| a.0).collect()), middle(around.iter().map(|a| a.1).collect()))
        })
        .collect();
    let mut px = Vec::with_capacity(made.px.len());
    for y in 0..base.h {
        for x in 0..base.w {
            let (fx, fy) = (x as f32 / BLOCK as f32, y as f32 / BLOCK as f32);
            let (x0, y0) = ((fx as usize).min(bw - 1), (fy as usize).min(bh - 1));
            let (x1, y1) = ((x0 + 1).min(bw - 1), (y0 + 1).min(bh - 1));
            let (tx, ty) = ((fx - x0 as f32).min(1.0), (fy - y0 as f32).min(1.0));
            let mix = |f: fn(&(f32, f32)) -> f32| {
                let (a, b) = (
                    f(&smooth[y0 * bw + x0]) * (1.0 - tx) + f(&smooth[y0 * bw + x1]) * tx,
                    f(&smooth[y1 * bw + x0]) * (1.0 - tx) + f(&smooth[y1 * bw + x1]) * tx,
                );
                a * (1.0 - ty) + b * ty
            };
            px.push(sample(made, x as f32 + mix(|v| v.0), y as f32 + mix(|v| v.1)));
        }
    }
    Img { w: base.w, h: base.h, px }
}

fn sample(i: &Img, x: f32, y: f32) -> [f32; 3] {
    let (x, y) = (x.clamp(0.0, i.w as f32 - 1.0), y.clamp(0.0, i.h as f32 - 1.0));
    let (x0, y0) = (x as usize, y as usize);
    let (x1, y1) = ((x0 + 1).min(i.w - 1), (y0 + 1).min(i.h - 1));
    let (tx, ty) = (x - x0 as f32, y - y0 as f32);
    let p = |x: usize, y: usize, c: usize| i.px[y * i.w + x][c];
    std::array::from_fn(|c| (p(x0, y0, c) * (1.0 - tx) + p(x1, y0, c) * tx) * (1.0 - ty) + (p(x0, y1, c) * (1.0 - tx) + p(x1, y1, c) * tx) * ty)
}

/// The tiles laid over `base`, each fading into the next across the overlap. A missing tile leaves the base there.
pub fn join(base: &Img, parts: &[(Tile, Img)]) -> Img {
    let mut sum = vec![[0.0f32; 4]; base.w * base.h];
    for (t, img) in parts {
        let edge = |i: usize, len: usize, start: usize, whole: usize| {
            let a = if start == 0 { 1.0 } else { (i as f32 + 1.0) / OVERLAP as f32 };
            let b = if start + len == whole { 1.0 } else { (len - i) as f32 / OVERLAP as f32 };
            a.min(b).clamp(0.001, 1.0)
        };
        for y in 0..t.h {
            for x in 0..t.w {
                let k = edge(x, t.w, t.x, base.w) * edge(y, t.h, t.y, base.h);
                let (o, p) = (&mut sum[(t.y + y) * base.w + t.x + x], img.px[y * t.w + x]);
                (0..3).for_each(|c| o[c] += p[c] * k);
                o[3] += k;
            }
        }
    }
    let px = sum.iter().zip(&base.px).map(|(s, b)| if s[3] > 0.0 { [s[0] / s[3], s[1] / s[3], s[2] / s[3]] } else { *b }).collect();
    Img { w: base.w, h: base.h, px }
}

#[cfg(test)]
mod edge_tests {
    use super::ease_out;

    #[test]
    fn a_movement_never_leaves_the_picture_and_is_whole_further_in() {
        for f in [-12.0f32, 12.0] {
            let at: Vec<f32> = (0..200).map(|x| x as f32 + ease_out(f, x as f32, 200, [40.0, 18.0])).collect();
            assert!(at.iter().all(|p| (0.0..=199.0).contains(p)), "{f}");
            assert!(at.windows(2).all(|p| p[1] > p[0]), "{f}: no line is shown twice");
            assert_eq!(at[100], 100.0 + f);
        }
    }
}
