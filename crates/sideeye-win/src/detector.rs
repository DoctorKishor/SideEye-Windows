use ndarray::Array4;
use ort::environment::Environment;
use ort::ep::CPU;
use ort::session::builder::GraphOptimizationLevel;
use ort::session::Session;
use ort::value::TensorRef;
use sideeye_core::FaceSample;

static YUNET_ONNX: &[u8] = include_bytes!("../assets/yunet.onnx");

const MIN_CONFIDENCE: f32 = 0.5;
const NMS_IOU_THRESHOLD: f32 = 0.3;

// Both width and height must be multiples of 32 for YuNet's FPN stride-32 upsample layers.
pub const ACTIVE_INPUT_SIZE: (usize, usize) = (320, 256);
pub const RESTING_INPUT_SIZE: (usize, usize) = (160, 128);

/// Canonical 3D facial landmarks (head units normalized to inter-ocular distance = 1.0).
/// Order matches YuNet keypoints: right eye, left eye, nose tip, right mouth, left mouth.
/// Axes: `+x` viewer's left (image right), `+y` down, `+z` away from camera into the face.
const MODEL_POINTS_3D: [[f64; 3]; 5] = [
    [-0.50, -0.53, 0.18], // 0: right eye
    [0.50, -0.53, 0.18],  // 1: left eye
    [0.00, 0.00, -0.58],  // 2: nose tip (protrudes toward camera)
    [-0.37, 0.53, 0.10],  // 3: right mouth corner
    [0.37, 0.53, 0.10],   // 4: left mouth corner
];

#[derive(Debug, Clone, PartialEq)]
pub struct DetectedFace {
    pub sample: FaceSample,
    /// Normalized bounding box `[x, y, width, height]` with top-left origin in `[0.0, 1.0]`.
    pub box_norm: [f32; 4],
}

#[derive(Debug, Clone, Copy)]
struct RawDetection {
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
    score: f32,
    kps: [[f32; 2]; 5],
}

pub struct FaceDetector {
    _env: Environment,
    yunet: Session,
    active_tensor: Array4<f32>,
    resting_tensor: Array4<f32>,
}

impl FaceDetector {
    pub fn new() -> Result<Self, String> {
        let env = ort::init()
            .with_name("sideeye")
            .build()
            .map_err(|e| format!("ort init failed: {e}"))?;

        let yunet = Session::builder(&env)
            .map_err(|e| format!("ort session builder failed: {e}"))?
            .with_optimization_level(GraphOptimizationLevel::Level3)
            .map_err(|e| format!("ort opt level failed: {e}"))?
            .with_memory_pattern(false)
            .map_err(|e| format!("ort memory pattern failed: {e}"))?
            .with_intra_threads(1)
            .map_err(|e| format!("ort intra threads failed: {e}"))?
            .with_inter_threads(1)
            .map_err(|e| format!("ort inter threads failed: {e}"))?
            .with_intra_op_spinning(false)
            .map_err(|e| format!("ort intra spinning failed: {e}"))?
            .with_inter_op_spinning(false)
            .map_err(|e| format!("ort inter spinning failed: {e}"))?
            .with_execution_providers([CPU::default().with_arena_allocator(false).build()])
            .map_err(|e| format!("ort CPU EP setup failed: {e}"))?
            .commit_from_memory(YUNET_ONNX)
            .map_err(|e| format!("ort commit_from_memory failed: {e}"))?;

        Ok(Self {
            _env: env,
            yunet,
            active_tensor: Array4::<f32>::zeros((1, 3, ACTIVE_INPUT_SIZE.1, ACTIVE_INPUT_SIZE.0)),
            resting_tensor: Array4::<f32>::zeros((1, 3, RESTING_INPUT_SIZE.1, RESTING_INPUT_SIZE.0)),
        })
    }

    /// Detects faces in a tightly packed RGB24 image (`width * height * 3` bytes).
    /// Runs YuNet at `160x120` when `resting == true` and `320x240` when `resting == false`.
    pub fn detect(
        &mut self,
        rgb: &[u8],
        width: u32,
        height: u32,
        resting: bool,
    ) -> Result<Vec<DetectedFace>, String> {
        if width == 0 || height == 0 || rgb.len() < (width as usize * height as usize * 3) {
            return Ok(Vec::new());
        }

        let (dst_w, dst_h, tensor) = if resting {
            (
                RESTING_INPUT_SIZE.0,
                RESTING_INPUT_SIZE.1,
                &mut self.resting_tensor,
            )
        } else {
            (
                ACTIVE_INPUT_SIZE.0,
                ACTIVE_INPUT_SIZE.1,
                &mut self.active_tensor,
            )
        };

        let scale = fill_yunet_bgr_tensor(rgb, width as usize, height as usize, dst_w, dst_h, tensor);

        let input_ref = TensorRef::from_array_view(&*tensor)
            .map_err(|e| format!("yunet TensorRef error: {e}"))?;
        let outputs = self
            .yunet
            .run(ort::inputs![input_ref])
            .map_err(|e| format!("yunet inference failed: {e}"))?;

        let mut raw = Vec::new();
        for stride in [8usize, 16, 32] {
            let cls_name = format!("cls_{stride}");
            let obj_name = format!("obj_{stride}");
            let bbox_name = format!("bbox_{stride}");
            let kps_name = format!("kps_{stride}");

            let (Some(cls_val), Some(obj_val), Some(bbox_val), Some(kps_val)) = (
                outputs.get(cls_name.as_str()),
                outputs.get(obj_name.as_str()),
                outputs.get(bbox_name.as_str()),
                outputs.get(kps_name.as_str()),
            ) else {
                continue;
            };

            let (_, cls_data) = cls_val
                .try_extract_tensor::<f32>()
                .map_err(|e| format!("extract {cls_name}: {e}"))?;
            let (_, obj_data) = obj_val
                .try_extract_tensor::<f32>()
                .map_err(|e| format!("extract {obj_name}: {e}"))?;
            let (_, bbox_data) = bbox_val
                .try_extract_tensor::<f32>()
                .map_err(|e| format!("extract {bbox_name}: {e}"))?;
            let (_, kps_data) = kps_val
                .try_extract_tensor::<f32>()
                .map_err(|e| format!("extract {kps_name}: {e}"))?;

            decode_yunet_stride(
                cls_data,
                obj_data,
                bbox_data,
                kps_data,
                stride,
                dst_w,
                dst_h,
                scale,
                width as f32,
                height as f32,
                MIN_CONFIDENCE,
                &mut raw,
            );
        }

        let kept = nms(raw, NMS_IOU_THRESHOLD);
        let mut detected = Vec::with_capacity(kept.len());
        let src_w = width as f32;
        let src_h = height as f32;

        for det in kept {
            let (yaw, pitch, _roll) = estimate_pose_from_5kps(&det.kps, src_w as f64, src_h as f64);

            let nx = (det.x1 / src_w).clamp(0.0, 1.0);
            let ny = (det.y1 / src_h).clamp(0.0, 1.0);
            let nw = ((det.x2 - det.x1) / src_w).clamp(0.0, 1.0 - nx);
            let nh = ((det.y2 - det.y1) / src_h).clamp(0.0, 1.0 - ny);
            let area = (nw * nh) as f64;

            // The 3D PnP solver already decouples roll from yaw and pitch, so `roll` is left at
            // `0.0` to avoid `ShieldEngine`'s Vision-specific roll-to-yaw compensation adding phantom yaw.
            detected.push(DetectedFace {
                sample: FaceSample::new(yaw, pitch, area),
                box_norm: [nx, ny, nw, nh],
            });
        }

        Ok(detected)
    }
}

/// Estimates `(yaw_deg, pitch_deg, roll_deg)` from YuNet's 5 facial keypoints using an analytical
/// geometric initialization refined by damped Gauss-Newton (Levenberg-Marquardt) 3D PnP.
///
/// Output signs match `sideeye-core`:
/// - `+yaw`: viewer turns toward their own left
/// - `+pitch`: viewer tilts head down
/// - `+roll`: head tilts toward viewer's left shoulder
pub fn estimate_pose_from_5kps(kps: &[[f32; 2]; 5], img_w: f64, img_h: f64) -> (f64, f64, f64) {
    let re = [kps[0][0] as f64, kps[0][1] as f64];
    let le = [kps[1][0] as f64, kps[1][1] as f64];
    let nose = [kps[2][0] as f64, kps[2][1] as f64];
    let rm = [kps[3][0] as f64, kps[3][1] as f64];
    let lm = [kps[4][0] as f64, kps[4][1] as f64];

    let eye_mid = [(re[0] + le[0]) * 0.5, (re[1] + le[1]) * 0.5];
    let mouth_mid = [(rm[0] + lm[0]) * 0.5, (rm[1] + lm[1]) * 0.5];

    let ex = le[0] - re[0];
    let ey = le[1] - re[1];
    let roll0 = ey.atan2(ex);
    let eye_dist = ex.hypot(ey);

    // De-rotate around eye_mid by -roll0 for an analytical initial guess.
    let (cr, sr) = ((-roll0).cos(), (-roll0).sin());
    let derot = |p: [f64; 2]| -> [f64; 2] {
        let dx = p[0] - eye_mid[0];
        let dy = p[1] - eye_mid[1];
        [dx * cr - dy * sr, dx * sr + dy * cr]
    };
    let n_d = derot(nose);
    let m_d = derot(mouth_mid);
    let face_h = m_d[1].abs().max(eye_dist * 0.6).max(4.0);
    let scale_px = eye_dist.max(face_h * 0.94).max(4.0);

    let mid_x = 0.5 * m_d[0];
    let yaw0 = ((n_d[0] - mid_x) / (0.58 * scale_px)).clamp(-0.92, 0.92).asin();
    let pitch_ratio = (n_d[1] / face_h) - 0.50;
    let pitch0 = (pitch_ratio * 1.4).clamp(-0.85, 0.85).asin();

    let fx = img_w.max(1.0);
    let cx = img_w * 0.5;
    let cy = img_h * 0.5;
    let tz0 = (fx / scale_px).max(1.5);
    let tx0 = (eye_mid[0] - cx) * tz0 / fx;
    let ty0 = ((eye_mid[1] - cy) * tz0 / fx) + 0.53;

    // State vector: [yaw, pitch, roll, tx, ty, tz]
    let mut state = [yaw0, pitch0, roll0, tx0, ty0, tz0];
    let obs = [re, le, nose, rm, lm];
    let mut lambda = 1e-2;

    for _ in 0..8 {
        let r0 = pnp_residuals(&state, &obs, fx, cx, cy);
        let err0: f64 = r0.iter().map(|v| v * v).sum();

        let mut j = [[0.0f64; 6]; 10];
        let eps_list = [1e-4, 1e-4, 1e-4, 1e-3, 1e-3, 1e-3];
        for col in 0..6 {
            let eps = eps_list[col];
            let mut s_p = state;
            s_p[col] += eps;
            let rp = pnp_residuals(&s_p, &obs, fx, cx, cy);
            for row in 0..10 {
                j[row][col] = (rp[row] - r0[row]) / eps;
            }
        }

        let mut a = [[0.0f64; 6]; 6];
        let mut b = [0.0f64; 6];
        for col_i in 0..6 {
            for row in 0..10 {
                b[col_i] -= j[row][col_i] * r0[row];
                for col_j in 0..6 {
                    a[col_i][col_j] += j[row][col_i] * j[row][col_j];
                }
            }
            a[col_i][col_i] += lambda * (a[col_i][col_i].max(1.0));
        }

        let Some(delta) = solve_6x6(a, b) else {
            break;
        };

        let mut cand = state;
        for k in 0..6 {
            cand[k] += delta[k];
        }
        cand[0] = cand[0].clamp(-1.45, 1.45);
        cand[1] = cand[1].clamp(-1.25, 1.25);
        cand[2] = cand[2].clamp(-1.5, 1.5);
        cand[5] = cand[5].max(1.0);

        let r1 = pnp_residuals(&cand, &obs, fx, cx, cy);
        let err1: f64 = r1.iter().map(|v| v * v).sum();
        if err1 < err0 {
            state = cand;
            lambda = (lambda * 0.3).max(1e-6);
            if delta[0].abs() < 1e-4 && delta[1].abs() < 1e-4 {
                break;
            }
        } else {
            lambda *= 4.0;
        }
    }

    (
        state[0].to_degrees().clamp(-85.0, 85.0),
        state[1].to_degrees().clamp(-75.0, 75.0),
        state[2].to_degrees().clamp(-85.0, 85.0),
    )
}

fn project_model_point(pt: [f64; 3], state: &[f64; 6], fx: f64, cx: f64, cy: f64) -> [f64; 2] {
    let [yaw, pitch, roll, tx, ty, tz] = *state;
    let (sy, cy_a) = (yaw.sin(), yaw.cos());
    let (sp, cp) = (pitch.sin(), pitch.cos());
    let (sr, cr) = (roll.sin(), roll.cos());

    // 1. Yaw around +Y (right-hand negative sense so +yaw shifts nose -z -> +x)
    let x1 = pt[0] * cy_a - pt[2] * sy;
    let y1 = pt[1];
    let z1 = pt[0] * sy + pt[2] * cy_a;

    // 2. Pitch around +X (+pitch shifts nose -z -> +y down)
    let x2 = x1;
    let y2 = y1 * cp - z1 * sp;
    let z2 = y1 * sp + z1 * cp;

    // 3. Roll around +Z
    let x3 = x2 * cr - y2 * sr + tx;
    let y3 = x2 * sr + y2 * cr + ty;
    let z3 = (z2 + tz).max(0.2);

    [fx * (x3 / z3) + cx, fx * (y3 / z3) + cy]
}

fn pnp_residuals(state: &[f64; 6], obs: &[[f64; 2]; 5], fx: f64, cx: f64, cy: f64) -> [f64; 10] {
    let mut r = [0.0f64; 10];
    for i in 0..5 {
        let proj = project_model_point(MODEL_POINTS_3D[i], state, fx, cx, cy);
        r[i * 2] = proj[0] - obs[i][0];
        r[i * 2 + 1] = proj[1] - obs[i][1];
    }
    r
}

fn solve_6x6(mut a: [[f64; 6]; 6], mut b: [f64; 6]) -> Option<[f64; 6]> {
    for i in 0..6 {
        let mut pivot_row = i;
        let mut max_val = a[i][i].abs();
        for r in (i + 1)..6 {
            if a[r][i].abs() > max_val {
                max_val = a[r][i].abs();
                pivot_row = r;
            }
        }
        if max_val < 1e-12 {
            return None;
        }
        if pivot_row != i {
            a.swap(i, pivot_row);
            b.swap(i, pivot_row);
        }
        let diag = a[i][i];
        for r in (i + 1)..6 {
            let factor = a[r][i] / diag;
            for c in i..6 {
                a[r][c] -= factor * a[i][c];
            }
            b[r] -= factor * b[i];
        }
    }
    let mut x = [0.0f64; 6];
    for i in (0..6).rev() {
        let mut sum = b[i];
        for c in (i + 1)..6 {
            sum -= a[i][c] * x[c];
        }
        x[i] = sum / a[i][i];
    }
    Some(x)
}

fn fill_yunet_bgr_tensor(
    rgb: &[u8],
    src_w: usize,
    src_h: usize,
    dst_w: usize,
    dst_h: usize,
    tensor: &mut Array4<f32>,
) -> f32 {
    let scale = (dst_w as f32 / src_w as f32).min(dst_h as f32 / src_h as f32);
    let scaled_w = ((src_w as f32 * scale).round() as usize).clamp(1, dst_w);
    let scaled_h = ((src_h as f32 * scale).round() as usize).clamp(1, dst_h);

    if scaled_w < dst_w || scaled_h < dst_h {
        tensor.fill(0.0);
    }

    for dy in 0..scaled_h {
        let sy = ((dy as f32 + 0.5) / scale - 0.5).clamp(0.0, (src_h - 1) as f32);
        let sy0 = sy.floor() as usize;
        let sy1 = (sy0 + 1).min(src_h - 1);
        let fy = sy - sy0 as f32;

        for dx in 0..scaled_w {
            let sx = ((dx as f32 + 0.5) / scale - 0.5).clamp(0.0, (src_w - 1) as f32);
            let sx0 = sx.floor() as usize;
            let sx1 = (sx0 + 1).min(src_w - 1);
            let fx = sx - sx0 as f32;

            let i00 = (sy0 * src_w + sx0) * 3;
            let i01 = (sy0 * src_w + sx1) * 3;
            let i10 = (sy1 * src_w + sx0) * 3;
            let i11 = (sy1 * src_w + sx1) * 3;

            let w00 = (1.0 - fx) * (1.0 - fy);
            let w01 = fx * (1.0 - fy);
            let w10 = (1.0 - fx) * fy;
            let w11 = fx * fy;

            let r = rgb[i00] as f32 * w00
                + rgb[i01] as f32 * w01
                + rgb[i10] as f32 * w10
                + rgb[i11] as f32 * w11;
            let g = rgb[i00 + 1] as f32 * w00
                + rgb[i01 + 1] as f32 * w01
                + rgb[i10 + 1] as f32 * w10
                + rgb[i11 + 1] as f32 * w11;
            let b = rgb[i00 + 2] as f32 * w00
                + rgb[i01 + 2] as f32 * w01
                + rgb[i10 + 2] as f32 * w10
                + rgb[i11 + 2] as f32 * w11;

            tensor[[0, 0, dy, dx]] = b;
            tensor[[0, 1, dy, dx]] = g;
            tensor[[0, 2, dy, dx]] = r;
        }
    }
    scale
}

#[allow(clippy::too_many_arguments)]
fn decode_yunet_stride(
    cls: &[f32],
    obj: &[f32],
    bbox: &[f32],
    kps: &[f32],
    stride: usize,
    input_w: usize,
    input_h: usize,
    scale: f32,
    src_w: f32,
    src_h: f32,
    conf_thresh: f32,
    out: &mut Vec<RawDetection>,
) {
    let cols = input_w / stride;
    let rows = input_h / stride;
    let total = rows * cols;
    if cls.len() < total || obj.len() < total || bbox.len() < total * 4 || kps.len() < total * 10 {
        return;
    }

    let stride_f = stride as f32;
    for r in 0..rows {
        for c in 0..cols {
            let idx = r * cols + c;
            let score = (cls[idx].clamp(0.0, 1.0) * obj[idx].clamp(0.0, 1.0)).sqrt();
            if score < conf_thresh {
                continue;
            }
            let b = idx * 4;
            let cx = (c as f32 + bbox[b]) * stride_f;
            let cy = (r as f32 + bbox[b + 1]) * stride_f;
            let bw = bbox[b + 2].exp() * stride_f;
            let bh = bbox[b + 3].exp() * stride_f;

            let x1 = ((cx - bw * 0.5) / scale).clamp(0.0, src_w);
            let y1 = ((cy - bh * 0.5) / scale).clamp(0.0, src_h);
            let x2 = ((cx + bw * 0.5) / scale).clamp(0.0, src_w);
            let y2 = ((cy + bh * 0.5) / scale).clamp(0.0, src_h);
            if x2 <= x1 || y2 <= y1 {
                continue;
            }

            let k_base = idx * 10;
            let mut landmarks = [[0.0f32; 2]; 5];
            for (kp_i, slot) in landmarks.iter_mut().enumerate() {
                slot[0] = ((c as f32 + kps[k_base + kp_i * 2]) * stride_f / scale).clamp(0.0, src_w);
                slot[1] =
                    ((r as f32 + kps[k_base + kp_i * 2 + 1]) * stride_f / scale).clamp(0.0, src_h);
            }

            out.push(RawDetection {
                x1,
                y1,
                x2,
                y2,
                score,
                kps: landmarks,
            });
        }
    }
}

fn nms(mut boxes: Vec<RawDetection>, iou_thresh: f32) -> Vec<RawDetection> {
    boxes.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut kept: Vec<RawDetection> = Vec::new();
    for candidate in boxes {
        let suppressed = kept
            .iter()
            .any(|other| iou(&candidate, other) > iou_thresh);
        if !suppressed {
            kept.push(candidate);
            if kept.len() >= 16 {
                break;
            }
        }
    }
    kept
}

fn iou(a: &RawDetection, b: &RawDetection) -> f32 {
    let ix1 = a.x1.max(b.x1);
    let iy1 = a.y1.max(b.y1);
    let ix2 = a.x2.min(b.x2);
    let iy2 = a.y2.min(b.y2);
    let inter = (ix2 - ix1).max(0.0) * (iy2 - iy1).max(0.0);
    if inter <= 0.0 {
        return 0.0;
    }
    let area_a = (a.x2 - a.x1) * (a.y2 - a.y1);
    let area_b = (b.x2 - b.x1) * (b.y2 - b.y1);
    inter / (area_a + area_b - inter).max(1e-6)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_dynamic_yunet_loads_and_infers_at_active_and_resting_resolutions() {
        let mut detector = FaceDetector::new().expect("dynamic YuNet should load");
        let blank = vec![128u8; 640 * 480 * 3];

        let active_faces = detector
            .detect(&blank, 640, 480, false)
            .expect("320x240 detect failed");
        assert!(active_faces.is_empty());

        let resting_faces = detector
            .detect(&blank, 640, 480, true)
            .expect("160x120 detect failed");
        assert!(resting_faces.is_empty());
    }

    #[test]
    fn yunet_decoder_and_nms_filter_suppress_and_decode_keypoints() {
        let cls = [0.2f32, 0.9, 0.9, 0.1];
        let obj = [0.9f32, 0.9, 0.85, 0.9];
        let bbox = [
            0.0, 0.0, 0.0, 0.0,
            0.5, 0.5, 1.5, 1.5,
            1.4, -0.4, 1.5, 1.5,
            0.0, 0.0, 0.0, 0.0,
        ];
        let kps = [0.0f32; 40];
        let mut raw = Vec::new();
        decode_yunet_stride(&cls, &obj, &bbox, &kps, 8, 16, 16, 1.0, 16.0, 16.0, 0.5, &mut raw);
        assert_eq!(raw.len(), 2);
        let kept = nms(raw, 0.3);
        assert_eq!(kept.len(), 1);
        assert!(kept[0].score > 0.85);
    }

    #[test]
    fn pnp_5_keypoint_solver_recovers_yaw_pitch_and_roll_accurately() {
        let cases: [(f64, f64, f64); 7] = [
            (0.0, 0.0, 0.0),
            (32.0, 0.0, 0.0),
            (-38.0, 0.0, 0.0),
            (0.0, 24.0, 0.0),
            (0.0, -20.0, 0.0),
            (25.0, 14.0, 22.0),
            (-22.0, -12.0, -18.0),
        ];

        for (yaw_deg, pitch_deg, roll_deg) in cases {
            let state = [
                yaw_deg.to_radians(),
                pitch_deg.to_radians(),
                roll_deg.to_radians(),
                0.2,
                -0.1,
                9.0,
            ];
            let mut kps = [[0.0f32; 2]; 5];
            for i in 0..5 {
                let p = project_model_point(MODEL_POINTS_3D[i], &state, 640.0, 320.0, 240.0);
                kps[i] = [p[0] as f32, p[1] as f32];
            }

            let (est_yaw, est_pitch, est_roll) = estimate_pose_from_5kps(&kps, 640.0, 480.0);
            assert!(
                (est_yaw - yaw_deg).abs() < 2.0,
                "yaw mismatch for ({yaw_deg}, {pitch_deg}, {roll_deg}): got {est_yaw}"
            );
            assert!(
                (est_pitch - pitch_deg).abs() < 2.0,
                "pitch mismatch for ({yaw_deg}, {pitch_deg}, {roll_deg}): got {est_pitch}"
            );
            assert!(
                (est_roll - roll_deg).abs() < 2.0,
                "roll mismatch for ({yaw_deg}, {pitch_deg}, {roll_deg}): got {est_roll}"
            );
        }
    }
}
