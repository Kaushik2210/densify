//! SSIMULACRA2 a few rows at a time (densify's addition, see vendor/README.md).
//!
//! `compute_frame_ssimulacra2` holds about 46 full-size `f32` planes at once:
//! 4.4 GB for a 24-megapixel photo, more than a browser allows. The blur only
//! looks `RADIUS` rows either way, so the same sums can be taken while rows
//! stream through. Only the half-size images for the next scale are kept.

use yuvxyb::{ColorPrimaries, LinearRgb, Rgb, TransferCharacteristic};

use crate::blur::consts::{
    MUL_IN_1, MUL_IN_3, MUL_IN_5, MUL_PREV2_1, MUL_PREV2_3, MUL_PREV2_5, MUL_PREV_1, MUL_PREV_3,
    MUL_PREV_5, RADIUS, VERT_MUL_IN_1, VERT_MUL_IN_3, VERT_MUL_IN_5, VERT_MUL_PREV_1,
    VERT_MUL_PREV_3, VERT_MUL_PREV_5,
};
use crate::{Msssim, MsssimScale, Ssimulacra2Error, NUM_SCALES};

/// Rows handled together. Even, so halving never splits a pair.
const BAND: usize = 32;

/// `a * b + c`. Without an FMA instruction (WebAssembly, baseline x86-64)
/// `mul_add` is a slow library call; going through `f64` is quick and differs
/// at most in the last bit. The recursive blurs need that: rounding twice adds
/// up along a large photo, and moved one's score by 0.4.
#[inline(always)]
fn fma(a: f32, b: f32, c: f32) -> f32 {
    if cfg!(any(target_feature = "fma", target_arch = "aarch64")) {
        a.mul_add(b, c)
    } else {
        (f64::from(a) * f64::from(b) + f64::from(c)) as f32
    }
}

/// Like [`crate::compute_frame_ssimulacra2`], for sRGB images read in bands.
///
/// `read(first, rows, source, distorted)` appends the gamma-encoded pixels
/// (0 to 1) of that many rows of each image.
///
/// # Errors
/// - If the images are smaller than 8x8 pixels
/// - If `read` gives the wrong number of pixels
pub fn compute_srgb_ssimulacra2_by_rows(
    width: usize,
    height: usize,
    mut read: impl FnMut(usize, usize, &mut Vec<[f32; 3]>, &mut Vec<[f32; 3]>),
) -> Result<f64, Ssimulacra2Error> {
    if width < 8 || height < 8 {
        return Err(Ssimulacra2Error::InvalidImageSize);
    }
    let mut msssim = Msssim::default();
    let mut scale = Scale::new(width, height);
    let mut half = [Half::new(width, height), Half::new(width, height)];
    let to_linear = ToLinear::new()?;
    let mut y = 0;
    while y < height {
        let rows = BAND.min(height - y);
        let mut a = Vec::with_capacity(width * rows);
        let mut b = Vec::with_capacity(width * rows);
        read(y, rows, &mut a, &mut b);
        let a = to_linear.apply(a, width, rows)?;
        let b = to_linear.apply(b, width, rows)?;
        half[0].push(&a, width);
        half[1].push(&b, width);
        scale.push(&a, &b);
        y += rows;
    }
    msssim.scales.push(scale.finish());

    let (mut width, mut height) = (width, height);
    for _ in 1..NUM_SCALES {
        // Checked before halving, as the original does: 8x8 gets a 4x4 scale.
        if width < 8 || height < 8 {
            break;
        }
        width = width.div_ceil(2);
        height = height.div_ceil(2);
        let mut scale = Scale::new(width, height);
        let mut next = [Half::new(width, height), Half::new(width, height)];
        for (a, b) in half[0]
            .data
            .chunks(width * BAND)
            .zip(half[1].data.chunks(width * BAND))
        {
            next[0].push(a, width);
            next[1].push(b, width);
            scale.push(a, b);
        }
        msssim.scales.push(scale.finish());
        half = next;
    }
    Ok(msssim.score())
}

/// yuvxyb's sRGB tone curve, with the 256 values an 8-bit image can have worked
/// out once: a `powf` for every sample takes longer than a blur.
struct ToLinear([(f32, f32); 256]);

impl ToLinear {
    fn new() -> Result<Self, Ssimulacra2Error> {
        let values: [f32; 256] = std::array::from_fn(|i| i as f32 / 255.0);
        let curve = linear(values.map(|v| [v; 3]).to_vec(), 256, 1)?;
        Ok(ToLinear(std::array::from_fn(|i| (values[i], curve[i][0]))))
    }

    fn apply(
        &self,
        pixels: Vec<[f32; 3]>,
        width: usize,
        rows: usize,
    ) -> Result<Vec<[f32; 3]>, Ssimulacra2Error> {
        let known = |v: f32| {
            let (from, to) = self.0[usize::from((v * 255.0 + 0.5) as u8)];
            (from == v).then_some(to)
        };
        // All or nothing: an image either has 8 bits or it doesn't.
        if pixels.len() == width * rows {
            let table: Option<Vec<[f32; 3]>> = pixels
                .iter()
                .map(|&[r, g, b]| Some([known(r)?, known(g)?, known(b)?]))
                .collect();
            if let Some(linear) = table {
                return Ok(linear);
            }
        }
        linear(pixels, width, rows)
    }
}

fn linear(
    data: Vec<[f32; 3]>,
    width: usize,
    rows: usize,
) -> Result<Vec<[f32; 3]>, Ssimulacra2Error> {
    let rgb = Rgb::new(
        data,
        width,
        rows,
        TransferCharacteristic::SRGB,
        ColorPrimaries::BT709,
    )
    .map_err(|_| Ssimulacra2Error::LinearRgbConversionFailed)?;
    LinearRgb::try_from(rgb)
        .map(LinearRgb::into_data)
        .map_err(|_| Ssimulacra2Error::LinearRgbConversionFailed)
}

/// `yuvxyb_math::cbrtf` for positive numbers, which gives the same result to the
/// last bit but can be inlined, so the compiler does several at a time.
#[inline(always)]
fn cbrt(x: f32) -> f32 {
    let mut t = f64::from(f32::from_bits(x.to_bits() / 3 + 709_958_130));
    let x = f64::from(x);
    for _ in 0..2 {
        let cube = t * t * t;
        t = t * (x + x + cube) / (x + cube + cube);
    }
    t as f32
}

/// An image halved in both directions, as `downscale_by_2` does it.
struct Half {
    data: Vec<[f32; 3]>,
}

impl Half {
    fn new(width: usize, height: usize) -> Self {
        Half {
            data: Vec::with_capacity(width.div_ceil(2) * height.div_ceil(2)),
        }
    }

    fn push(&mut self, band: &[[f32; 3]], width: usize) {
        for pair in band.chunks(width * 2) {
            let (top, bottom) = pair.split_at(width);
            let bottom = if bottom.is_empty() { top } else { bottom };
            for (t, b) in top.chunks(2).zip(bottom.chunks(2)) {
                let (t0, t1) = (t[0], t[t.len() - 1]);
                let (b0, b1) = (b[0], b[b.len() - 1]);
                self.data
                    .push([0, 1, 2].map(|c| (t0[c] + t1[c] + b0[c] + b1[c]) * 0.25));
            }
        }
    }
}

/// The error sums of one scale, for its three channels.
struct Scale {
    width: usize,
    height: usize,
    channels: [Channel; 3],
}

impl Scale {
    fn new(width: usize, height: usize) -> Self {
        Scale {
            width,
            height,
            channels: [(); 3].map(|()| Channel::new(width)),
        }
    }

    fn push(&mut self, a: &[[f32; 3]], b: &[[f32; 3]]) {
        let (a, b) = (positive_xyb(a), positive_xyb(b));
        let width = self.width;
        let run = |(c, channel): (usize, &mut Channel)| {
            for (a, b) in a[c].chunks_exact(width).zip(b[c].chunks_exact(width)) {
                channel.push(Some((a, b)));
            }
        };
        #[cfg(feature = "rayon")]
        {
            use rayon::iter::{
                IndexedParallelIterator, IntoParallelRefMutIterator, ParallelIterator,
            };
            self.channels.par_iter_mut().enumerate().for_each(run);
        }
        #[cfg(not(feature = "rayon"))]
        self.channels.iter_mut().enumerate().for_each(run);
    }

    fn finish(mut self) -> MsssimScale {
        let one_per_pixels = 1.0f64 / (self.width * self.height) as f64;
        let mut out = MsssimScale::default();
        for (c, channel) in self.channels.iter_mut().enumerate() {
            for _ in 0..RADIUS - 1 {
                channel.push(None);
            }
            let norms = |i: usize| {
                [
                    one_per_pixels * channel.sum1[i],
                    (one_per_pixels * channel.sum4[i]).sqrt().sqrt(),
                ]
            };
            out.avg_ssim[c * 2..c * 2 + 2].copy_from_slice(&norms(0));
            out.avg_edgediff[c * 4..c * 4 + 2].copy_from_slice(&norms(1));
            out.avg_edgediff[c * 4 + 2..c * 4 + 4].copy_from_slice(&norms(2));
        }
        out
    }
}

/// Linear RGB to the planes the metric compares (`make_positive_xyb` of XYB).
fn positive_xyb(rgb: &[[f32; 3]]) -> [Vec<f32>; 3] {
    // yuvxyb's opsin absorbance matrix and bias.
    const M: [[f32; 3]; 3] = [
        [0.30, 1.0 - 0.078 - 0.30, 0.078],
        [0.23, 1.0 - 0.078 - 0.23, 0.078],
        [
            0.243_422_69,
            0.204_767_45,
            1.0 - 0.243_422_69 - 0.204_767_45,
        ],
    ];
    const BIAS: f32 = 0.003_793_073_4;
    let bias_root = cbrt(BIAS);
    // Plane by plane, which vectorises.
    let mut out = M.map(|m| {
        rgb.iter()
            .map(|p| {
                let v = fma(m[0], p[0], fma(m[1], p[1], fma(m[2], p[2], BIAS)));
                cbrt(if v < 0.0 { 0.0 } else { v }) - bias_root
            })
            .collect::<Vec<f32>>()
    });
    let [l, m, s] = &mut out;
    for ((l, m), s) in l.iter_mut().zip(m).zip(s) {
        let (x, y) = (0.5 * (*l - *m), 0.5 * (*l + *m));
        *l = fma(x, 14.0, 0.42);
        *m = y + 0.01;
        *s = (*s - y) + 0.55;
    }
    out
}

/// One channel: both images, their products, and five blurs, streaming.
struct Channel {
    width: usize,
    /// The last `RADIUS` rows of each image: blurred rows come out that late.
    recent: [Vec<f32>; 2],
    row: usize,
    /// Blurs of a, b, a*a, b*b and a*b.
    blurs: [Vertical; 5],
    padded: Vec<f32>,
    across: Vec<f32>,
    blurred: [Vec<f32>; 5],
    /// 1-norm and 4-norm sums of the SSIM, ringing and blurring errors.
    sum1: [f64; 3],
    sum4: [f64; 3],
}

impl Channel {
    fn new(width: usize) -> Self {
        Channel {
            width,
            recent: [(); 2].map(|()| vec![0.0; width * RADIUS]),
            row: 0,
            blurs: [(); 5].map(|()| Vertical::new(width)),
            padded: vec![0.0; width + 3 * RADIUS],
            across: vec![0.0; width],
            blurred: [(); 5].map(|()| vec![0.0; width]),
            sum1: [0.0; 3],
            sum4: [0.0; 3],
        }
    }

    /// Next row of both images, or `None` below the last one.
    fn push(&mut self, rows: Option<(&[f32], &[f32])>) {
        let w = self.width;
        if let Some((a, b)) = rows {
            let at = self.row % RADIUS * w;
            self.recent[0][at..at + w].copy_from_slice(a);
            self.recent[1][at..at + w].copy_from_slice(b);
        }
        for (i, (blur, out)) in self.blurs.iter_mut().zip(&mut self.blurred).enumerate() {
            let Some((a, b)) = rows else {
                blur.push(None, out);
                continue;
            };
            let input = &mut self.padded[2 * RADIUS..2 * RADIUS + w];
            match i {
                0 => input.copy_from_slice(a),
                1 => input.copy_from_slice(b),
                _ => {
                    let (x, y) = [(a, a), (b, b), (a, b)][i - 2];
                    for ((o, x), y) in input.iter_mut().zip(x).zip(y) {
                        *o = x * y;
                    }
                }
            }
            horizontal(&self.padded, &mut self.across);
            blur.push(Some(&self.across), out);
        }
        self.row += 1;
        if self.row >= RADIUS {
            self.add((self.row - RADIUS) % RADIUS * w);
        }
    }

    /// `ssim_map` and `edge_diff_map` for one row.
    fn add(&mut self, at: usize) {
        const C2: f32 = 0.0009;
        let w = self.width;
        let (a, b) = (&self.recent[0][at..at + w], &self.recent[1][at..at + w]);
        let [mu1, mu2, s11, s22, s12] = &self.blurred;
        let (mu1, mu2) = (&mu1[..w], &mu2[..w]);
        let (s11, s22, s12) = (&s11[..w], &s22[..w], &s12[..w]);
        let (sum1, sum4) = (&mut self.sum1, &mut self.sum4);
        let mut tally = |i: usize, v: f64| {
            sum1[i] += v;
            sum4[i] += (v * v) * (v * v);
        };
        for x in 0..w {
            let (m1, m2) = (mu1[x], mu2[x]);
            let diff = m1 - m2;
            let num_m = fma(diff, -diff, 1.0);
            let num_s = fma(2.0, s12[x] - m1 * m2, C2);
            let denom_s = (s11[x] - m1 * m1) + (s22[x] - m2 * m2) + C2;
            tally(0, (1.0 - f64::from((num_m * num_s) / denom_s)).max(0.0));

            let d =
                (1.0 + f64::from((b[x] - m2).abs())) / (1.0 + f64::from((a[x] - m1).abs())) - 1.0;
            tally(1, d.max(0.0));
            tally(2, (-d).max(0.0));
        }
    }
}

/// `RecursiveGaussian::horizontal_row`; `padded` is the row with `2 * RADIUS`
/// zeros before it and `RADIUS` after.
fn horizontal(padded: &[f32], output: &mut [f32]) {
    const PREV2: [f32; 3] = [MUL_PREV2_1, MUL_PREV2_3, MUL_PREV2_5];
    const PREV: [f32; 3] = [MUL_PREV_1, MUL_PREV_3, MUL_PREV_5];
    let mut prev = [0f32; 3];
    let mut prev2 = [0f32; 3];
    let mut step = |left: f32, right: f32| {
        let sum = left + right;
        let mut out = [sum * MUL_IN_1, sum * MUL_IN_3, sum * MUL_IN_5];
        for i in 0..3 {
            out[i] = fma(PREV2[i], prev2[i], out[i]);
            out[i] = fma(PREV[i], prev[i], out[i]);
        }
        prev2 = prev;
        prev = out;
        out[0] + out[1] + out[2]
    };
    // Output n reads inputs n - RADIUS - 1 and n + RADIUS - 1; n starts at
    // 1 - RADIUS, where the left one is still in the zeros.
    let right = &padded[2 * RADIUS..];
    for &r in &right[..RADIUS - 1] {
        step(0.0, r);
    }
    let left = &padded[RADIUS - 1..];
    for ((o, &l), &r) in output.iter_mut().zip(left).zip(&right[RADIUS - 1..]) {
        *o = step(l, r);
    }
}

/// `RecursiveGaussian::vertical_pass`, a row at a time: each output row comes
/// `RADIUS - 1` rows after its input.
struct Vertical {
    width: usize,
    /// The last `2 * RADIUS` input rows.
    recent: Vec<f32>,
    row: usize,
    prev: [Vec<f32>; 3],
    prev2: [Vec<f32>; 3],
}

impl Vertical {
    fn new(width: usize) -> Self {
        Vertical {
            width,
            recent: vec![0.0; width * 2 * RADIUS],
            row: 0,
            prev: [(); 3].map(|()| vec![0.0; width]),
            prev2: [(); 3].map(|()| vec![0.0; width]),
        }
    }

    fn push(&mut self, input: Option<&[f32]>, out: &mut [f32]) {
        const IN: [f32; 3] = [VERT_MUL_IN_1, VERT_MUL_IN_3, VERT_MUL_IN_5];
        const PREV: [f32; 3] = [VERT_MUL_PREV_1, VERT_MUL_PREV_3, VERT_MUL_PREV_5];
        let at = self.row % (2 * RADIUS) * self.width;
        // The row leaving the window; it becomes the sum of both ends.
        let ends = &mut self.recent[at..at + self.width];
        if let Some(input) = input {
            for (e, i) in ends.iter_mut().zip(input) {
                *e += i;
            }
        }
        out.fill(0.0);
        for k in 0..3 {
            for (((o, &sum), p), p2) in out
                .iter_mut()
                .zip(&*ends)
                .zip(&self.prev[k])
                .zip(&mut self.prev2[k])
            {
                let v = fma(sum, IN[k], -fma(*p, PREV[k], *p2));
                *p2 = v;
                *o += v;
            }
            std::mem::swap(&mut self.prev[k], &mut self.prev2[k]);
        }
        match input {
            Some(input) => ends.copy_from_slice(input),
            None => ends.fill(0.0),
        }
        self.row += 1;
    }
}
