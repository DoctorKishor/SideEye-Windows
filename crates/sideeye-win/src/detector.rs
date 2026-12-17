use ndarray::Array4;
use ort::environment::Environment;
use ort::ep::CPU;
use ort::session::builder::GraphOptimizationLevel;
use ort::session::Session;
use ort::value::TensorRef;
use sideeye_core::FaceSample;

static YUNET_ONNX: &[u8] = include_bytes!("../assets/yunet.onnx");
static WHENET_ONNX: &[u8] = include_bytes!("../assets/whenet.onnx");
static MOBILEFACENET_ONNX: &[u8] = include_bytes!("../assets/mobilefacenet.onnx");

const MIN_CONFIDENCE: f32 = 0.62;
const SECONDARY_MIN_CONFIDENCE: f32 = 0.70;
const NMS_IOU_THRESHOLD: f32 = 0.3;
const NMS_IOM_THRESHOLD: f32 = 0.45;
pub const PRIMARY_NOSE_OFFSET_SKIP_RATIO: f32 = 0.18;
pub const PRIMARY_VERT_OFFSET_SKIP_RATIO: f32 = 0.25;

// Both width and height must be multiples of 32 for YuNet's FPN stride-32 upsample layers.
pub const YUNET_INPUT_SIZE: (usize, usize) = (320, 320);
const WHENET_SIZE: usize = 224;
const EMBED_SIZE: usize = 112;

/// Canonical ArcFace/MobileFaceNet 112x112 destination landmarks:
/// right eye, left eye, nose tip, right mouth corner, left mouth corner.
const ARCFACE_DST_112: [[f64; 2]; 5] = [
    [38.2946, 51.6963],
    [73.5318, 51.5014],
    [56.0252, 71.7366],
    [41.5493, 92.3655],
    [70.7299, 92.2041],
];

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
    /// Normalized 5 facial keypoints `[x, y]` in `[0.0, 1.0]`: right eye, left eye, nose, right mouth, left mouth.
    pub kps_norm: [[f32; 2]; 5],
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
    whenet: Session,
    embedder: Option<Session>,
    yunet_tensor: Array4<f32>,
    whenet_tensor: Array4<f32>,
    embed_tensor: Array4<f32>,
    scratch_raw: Vec<RawDetection>,
    scratch_kept: Vec<RawDetection>,
}

impl FaceDetector {
    fn build_cpu_session(env: &Environment, bytes: &[u8]) -> Result<Session, String> {
        Session::builder(env)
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
            .commit_from_memory(bytes)
            .map_err(|e| format!("ort commit_from_memory failed: {e}"))
    }

    pub fn new() -> Result<Self, String> {
        let env = ort::init()
            .with_name("sideeye")
            .build()
            .map_err(|e| format!("ort init failed: {e}"))?;

        let yunet = Self::build_cpu_session(&env, YUNET_ONNX)?;
        let whenet = Self::build_cpu_session(&env, WHENET_ONNX)?;

        Ok(Self {
            _env: env,
            yunet,
            whenet,
            embedder: None,
            yunet_tensor: Array4::<f32>::zeros((1, 3, YUNET_INPUT_SIZE.1, YUNET_INPUT_SIZE.0)),
            whenet_tensor: Array4::<f32>::zeros((1, 3, WHENET_SIZE, WHENET_SIZE)),
            embed_tensor: Array4::<f32>::zeros((1, 3, EMBED_SIZE, EMBED_SIZE)),
            scratch_raw: Vec::with_capacity(64),
            scratch_kept: Vec::with_capacity(16),
        })
    }

    pub fn has_embedder_loaded(&self) -> bool {
        self.embedder.is_some()
    }

    pub fn unload_embedder(&mut self) {
        self.embedder = None;
    }

    #[cfg(test)]
    fn ensure_embedder(&mut self) -> Result<&mut Session, String> {
        if self.embedder.is_none() {
            self.embedder = Some(Self::build_cpu_session(&self._env, MOBILEFACENET_ONNX)?);
        }
        Ok(self.embedder.as_mut().expect("embedder initialized"))
    }

    /// Aligns a face to 112x112 using its 5 normalized keypoints and returns an L2-normalized embedding.
    pub fn embed_face(
        &mut self,
        rgb: &[u8],
        width: u32,
        height: u32,
        kps_norm: &[[f32; 2]; 5],
    ) -> Result<Vec<f32>, String> {
        if width == 0 || height == 0 || rgb.len() < (width as usize * height as usize * 3) {
            return Err("invalid image buffer for face embedding".to_string());
        }
        fill_aligned_face_112(
            rgb,
            width as usize,
            height as usize,
            kps_norm,
            &mut self.embed_tensor,
        );
        let embed_tensor_ref = &self.embed_tensor;
        let embedder = if let Some(ref mut s) = self.embedder {
            s
        } else {
            self.embedder = Some(Self::build_cpu_session(&self._env, MOBILEFACENET_ONNX)?);
            self.embedder.as_mut().unwrap()
        };
        let input_ref1 = TensorRef::from_array_view(embed_tensor_ref)
            .map_err(|e| format!("mobilefacenet TensorRef error: {e}"))?;
        let input_ref2 = TensorRef::from_array_view(embed_tensor_ref)
            .map_err(|e| format!("mobilefacenet TensorRef2 error: {e}"))?;
        let outputs = embedder
            .run(ort::inputs!["img1" => input_ref1, "img2" => input_ref2])
            .map_err(|e| format!("mobilefacenet inference failed: {e}"))?;
        let (_, data) = outputs[0]
            .try_extract_tensor::<f32>()
            .map_err(|e| format!("mobilefacenet extract failed: {e}"))?;
        if data.len() < 128 {
            return Err(format!("unexpected embedding length: {}", data.len()));
        }
        let mut emb = data[..128].to_vec();
        l2_normalize(&mut emb);
        Ok(emb)
    }

    /// Detects faces and head poses, skipping `whenet.onnx` on the primary face when
    /// `!look_away_enabled && !force_primary_pose`, OR when `!away_active && !popover_open && !has_close_secondary`
    /// and landmarks are squarely centered (`|horiz_ratio| < 0.18 && |vert_ratio| < 0.25`).
    #[allow(clippy::too_many_arguments)]
    pub fn detect_with_options(
        &mut self,
        rgb: &[u8],
        width: u32,
        height: u32,
        look_away_enabled: bool,
        away_active: bool,
        popover_open: bool,
        secondary_min_area: f64,
        check_secondary_gaze: bool,
        force_primary_pose: bool,
        battery_saver: bool,
    ) -> Result<Vec<DetectedFace>, String> {
        if width == 0 || height == 0 || rgb.len() < (width as usize * height as usize * 3) {
            return Ok(Vec::new());
        }

        let (dst_w, dst_h) = YUNET_INPUT_SIZE;
        let scale = fill_yunet_bgr_tensor(
            rgb,
            width as usize,
            height as usize,
            dst_w,
            dst_h,
            &mut self.yunet_tensor,
        );

        let input_ref = TensorRef::from_array_view(&self.yunet_tensor)
            .map_err(|e| format!("yunet TensorRef error: {e}"))?;
        let outputs = self
            .yunet
            .run(ort::inputs![input_ref])
            .map_err(|e| format!("yunet inference failed: {e}"))?;

        self.scratch_raw.clear();
        const YUNET_STRIDES: [(&str, &str, &str, &str, usize); 3] = [
            ("cls_8", "obj_8", "bbox_8", "kps_8", 8),
            ("cls_16", "obj_16", "bbox_16", "kps_16", 16),
            ("cls_32", "obj_32", "bbox_32", "kps_32", 32),
        ];
        for (cls_name, obj_name, bbox_name, kps_name, stride) in YUNET_STRIDES {
            let (Some(cls_val), Some(obj_val), Some(bbox_val), Some(kps_val)) = (
                outputs.get(cls_name),
                outputs.get(obj_name),
                outputs.get(bbox_name),
                outputs.get(kps_name),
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
                &mut self.scratch_raw,
            );
        }

        self.scratch_raw
            .retain(|d| is_plausible_face_px(d.x1, d.y1, d.x2, d.y2, &d.kps));
        nms_into(&mut self.scratch_raw, NMS_IOU_THRESHOLD, &mut self.scratch_kept);
        let src_w = width as f32;
        let src_h = height as f32;
        let frame_area = (src_w * src_h).max(1.0);

        if let Some(pidx) = self
            .scratch_kept
            .iter()
            .enumerate()
            .max_by(|(_, a), (_, b)| {
                let aa = (a.x2 - a.x1) * (a.y2 - a.y1);
                let ab = (b.x2 - b.x1) * (b.y2 - b.y1);
                aa.total_cmp(&ab)
            })
            .map(|(i, _)| i)
        {
            let mut idx = 0usize;
            self.scratch_kept.retain(|det| {
                let keep = idx == pidx || det.score >= SECONDARY_MIN_CONFIDENCE;
                idx += 1;
                keep
            });
        }

        let primary_idx = self
            .scratch_kept
            .iter()
            .enumerate()
            .max_by(|(_, a), (_, b)| {
                let aa = (a.x2 - a.x1) * (a.y2 - a.y1);
                let ab = (b.x2 - b.x1) * (b.y2 - b.y1);
                aa.total_cmp(&ab)
            })
            .map(|(i, _)| i);

        let has_close_secondary = self.scratch_kept.iter().enumerate().any(|(i, d)| {
            Some(i) != primary_idx
                && (((d.x2 - d.x1) * (d.y2 - d.y1)) / frame_area) as f64 >= secondary_min_area
        });

        let mut detected = Vec::with_capacity(self.scratch_kept.len());
        let kept_len = self.scratch_kept.len();
        for idx in 0..kept_len {
            let det = self.scratch_kept[idx];
            let nx = (det.x1 / src_w).clamp(0.0, 1.0);
            let ny = (det.y1 / src_h).clamp(0.0, 1.0);
            let nw = ((det.x2 - det.x1) / src_w).clamp(0.0, 1.0 - nx);
            let nh = ((det.y2 - det.y1) / src_h).clamp(0.0, 1.0 - ny);
            let area = (nw * nh) as f64;

            let sample = if Some(idx) == primary_idx {
                let (horiz_ratio, vert_ratio) = nose_offset_ratios(&det.kps);
                let need_whenet = should_run_primary_whenet(
                    force_primary_pose,
                    look_away_enabled,
                    away_active,
                    has_close_secondary,
                    battery_saver,
                    horiz_ratio,
                    vert_ratio,
                );
                if need_whenet {
                    let (yaw, pitch, roll) = run_whenet_pose(
                        &mut self.whenet,
                        &mut self.whenet_tensor,
                        rgb,
                        width as usize,
                        height as usize,
                        &det,
                    )?;
                    FaceSample::new(yaw, pitch, area).with_roll(roll)
                } else if popover_open {
                    let (yaw, pitch, roll) =
                        estimate_pose_from_5kps(&det.kps, width as f64, height as f64);
                    FaceSample::new(yaw, pitch, area).with_roll(roll)
                } else {
                    FaceSample::new(0.0, 0.0, area)
                }
            } else if check_secondary_gaze && area >= secondary_min_area {
                let (yaw, pitch, roll) = run_whenet_pose(
                    &mut self.whenet,
                    &mut self.whenet_tensor,
                    rgb,
                    width as usize,
                    height as usize,
                    &det,
                )?;
                FaceSample::new(yaw, pitch, area).with_roll(roll)
            } else {
                FaceSample::new(0.0, 0.0, area)
            };

            let mut kps_norm = [[0.0f32; 2]; 5];
            for (i, slot) in kps_norm.iter_mut().enumerate() {
                slot[0] = (det.kps[i][0] / src_w).clamp(0.0, 1.0);
                slot[1] = (det.kps[i][1] / src_h).clamp(0.0, 1.0);
            }

            detected.push(DetectedFace {
                sample,
                box_norm: [nx, ny, nw, nh],
                kps_norm,
            });
        }

        if let Some(pidx) = primary_idx {
            let mut effective_yaw = detected[pidx].sample.yaw;
            if effective_yaw == 0.0 && detected.len() > 1 {
                let (horiz_ratio, _) = nose_offset_ratios(&self.scratch_kept[pidx].kps);
                if horiz_ratio.abs() >= 0.40 {
                    effective_yaw = 45.0;
                }
            }
            filter_profile_split_faces(&mut detected, effective_yaw);
        }

        Ok(detected)
    }

    pub fn detect(
        &mut self,
        rgb: &[u8],
        width: u32,
        height: u32,
        resting: bool,
    ) -> Result<Vec<DetectedFace>, String> {
        self.detect_with_options(
            rgb,
            width,
            height,
            true,
            !resting,
            !resting,
            0.018,
            true,
            false,
            false,
        )
    }
}

pub fn should_run_primary_whenet(
    force_primary_pose: bool,
    look_away_enabled: bool,
    away_active: bool,
    has_close_secondary: bool,
    battery_saver: bool,
    horiz_ratio: f32,
    vert_ratio: f32,
) -> bool {
    let horiz_thresh = if battery_saver {
        0.22
    } else {
        PRIMARY_NOSE_OFFSET_SKIP_RATIO
    };
    force_primary_pose
        || (look_away_enabled
            && (away_active
                || has_close_secondary
                || horiz_ratio.abs() >= horiz_thresh
                || vert_ratio.abs() >= PRIMARY_VERT_OFFSET_SKIP_RATIO))
}

/// Computes horizontal `(nose_x - eye_mid_x) / eye_distance` and vertical `((nose_y - eye_mid_y) / face_h) - 0.50`
/// from YuNet's 5 facial keypoints for lightweight centered-pose gating before running `whenet.onnx`.
pub fn nose_offset_ratios(kps: &[[f32; 2]; 5]) -> (f32, f32) {
    let re = kps[0];
    let le = kps[1];
    let nose = kps[2];
    let rm = kps[3];
    let lm = kps[4];

    let eye_dist = (le[0] - re[0]).hypot(le[1] - re[1]).max(1.0);
    let eye_mid_x = 0.5 * (re[0] + le[0]);
    let eye_mid_y = 0.5 * (re[1] + le[1]);
    let mouth_mid_y = 0.5 * (rm[1] + lm[1]);
    let face_h = (mouth_mid_y - eye_mid_y).abs().max(eye_dist * 0.6).max(1.0);

    let horiz = (nose[0] - eye_mid_x) / eye_dist;
    let vert = ((nose[1] - eye_mid_y) / face_h) - 0.50;
    (horiz, vert)
}

fn run_whenet_pose(
    whenet: &mut Session,
    whenet_tensor: &mut Array4<f32>,
    rgb: &[u8],
    width: usize,
    height: usize,
    det: &RawDetection,
) -> Result<(f64, f64, f64), String> {
    fill_whenet_crop(rgb, width, height, det, whenet_tensor);
    let whenet_ref = TensorRef::from_array_view(&*whenet_tensor)
        .map_err(|e| format!("whenet TensorRef error: {e}"))?;
    let pose_out = whenet
        .run(ort::inputs![whenet_ref])
        .map_err(|e| format!("whenet inference failed: {e}"))?;
    let (_, pose_data) = pose_out[0]
        .try_extract_tensor::<f32>()
        .map_err(|e| format!("whenet output extract failed: {e}"))?;
    if pose_data.len() >= 3 {
        Ok(map_whenet_pose_to_sideeye(
            pose_data[0],
            pose_data[1],
            pose_data[2],
        ))
    } else {
        Ok(estimate_pose_from_5kps(&det.kps, width as f64, height as f64))
    }
}

/// Maps `whenet_1x3x224x224_prepost.onnx` raw `[yaw, roll, pitch]` degrees into SideEyeCore's
/// convention (`+yaw` = viewer turning left, `+pitch` = viewer tilting down).
pub fn map_whenet_pose_to_sideeye(whenet_yaw: f32, whenet_roll: f32, whenet_pitch: f32) -> (f64, f64, f64) {
    (-whenet_yaw as f64, -whenet_pitch as f64, whenet_roll as f64)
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

    let plane_len = dst_w * dst_h;
    let Some(data) = tensor.as_slice_mut() else {
        return scale;
    };
    let (plane_b, rest) = data.split_at_mut(plane_len);
    let (plane_g, plane_r) = rest.split_at_mut(plane_len);

    // Exact 1:1 fast path when source matches scaled size (e.g. 320x240 half-res frame).
    if scaled_w == src_w && scaled_h == src_h {
        for dy in 0..scaled_h {
            let src_row = &rgb[dy * src_w * 3..(dy + 1) * src_w * 3];
            let dst_off = dy * dst_w;
            for dx in 0..scaled_w {
                let s = dx * 3;
                let d = dst_off + dx;
                plane_b[d] = src_row[s + 2] as f32;
                plane_g[d] = src_row[s + 1] as f32;
                plane_r[d] = src_row[s] as f32;
            }
        }
        return scale;
    }

    let mut x_map = [(0usize, 0usize, 1.0f32, 0.0f32); 640];
    let x_slice = &mut x_map[..scaled_w.min(640)];
    for (dx, slot) in x_slice.iter_mut().enumerate() {
        let sx = ((dx as f32 + 0.5) / scale - 0.5).clamp(0.0, (src_w - 1) as f32);
        let sx0 = sx.floor() as usize;
        let sx1 = (sx0 + 1).min(src_w - 1);
        let fx = sx - sx0 as f32;
        *slot = (sx0 * 3, sx1 * 3, 1.0 - fx, fx);
    }

    for dy in 0..scaled_h {
        let sy = ((dy as f32 + 0.5) / scale - 0.5).clamp(0.0, (src_h - 1) as f32);
        let sy0 = sy.floor() as usize;
        let sy1 = (sy0 + 1).min(src_h - 1);
        let fy = sy - sy0 as f32;
        let wy0 = 1.0 - fy;
        let wy1 = fy;
        let row0 = &rgb[sy0 * src_w * 3..(sy0 + 1) * src_w * 3];
        let row1 = &rgb[sy1 * src_w * 3..(sy1 + 1) * src_w * 3];
        let dst_off = dy * dst_w;

        for (dx, &(o0, o1, wx0, wx1)) in x_slice.iter().enumerate() {
            let w00 = wx0 * wy0;
            let w01 = wx1 * wy0;
            let w10 = wx0 * wy1;
            let w11 = wx1 * wy1;

            let d = dst_off + dx;
            plane_r[d] = row0[o0] as f32 * w00
                + row0[o1] as f32 * w01
                + row1[o0] as f32 * w10
                + row1[o1] as f32 * w11;
            plane_g[d] = row0[o0 + 1] as f32 * w00
                + row0[o1 + 1] as f32 * w01
                + row1[o0 + 1] as f32 * w10
                + row1[o1 + 1] as f32 * w11;
            plane_b[d] = row0[o0 + 2] as f32 * w00
                + row0[o1 + 2] as f32 * w01
                + row1[o0 + 2] as f32 * w10
                + row1[o1 + 2] as f32 * w11;
        }
    }
    scale
}

fn fill_whenet_crop(
    rgb: &[u8],
    src_w: usize,
    src_h: usize,
    b: &RawDetection,
    tensor: &mut Array4<f32>,
) {
    let bw = (b.x2 - b.x1).max(1.0);
    let bh = (b.y2 - b.y1).max(1.0);
    let x_min = (b.x1 - bw * 0.2).max(0.0);
    let x_max = (b.x2 + bw * 0.2).min(src_w as f32);
    let y_min = (b.y1 - bh * 0.1).max(0.0);
    let y_max = (b.y2 + bh * 0.1).min(src_h as f32);

    let crop_w = (x_max - x_min).max(1.0);
    let crop_h = (y_max - y_min).max(1.0);

    let plane_len = WHENET_SIZE * WHENET_SIZE;
    let Some(data) = tensor.as_slice_mut() else {
        return;
    };
    let (plane_r, rest) = data.split_at_mut(plane_len);
    let (plane_g, plane_b) = rest.split_at_mut(plane_len);

    let mut x_map = [(0usize, 0usize, 1.0f32, 0.0f32); WHENET_SIZE];
    for (dx, slot) in x_map.iter_mut().enumerate() {
        let sx = (x_min + (dx as f32 + 0.5) * crop_w / WHENET_SIZE as f32 - 0.5)
            .clamp(0.0, (src_w - 1) as f32);
        let sx0 = sx.floor() as usize;
        let sx1 = (sx0 + 1).min(src_w - 1);
        let fx = sx - sx0 as f32;
        *slot = (sx0 * 3, sx1 * 3, 1.0 - fx, fx);
    }

    for dy in 0..WHENET_SIZE {
        let sy = (y_min + (dy as f32 + 0.5) * crop_h / WHENET_SIZE as f32 - 0.5)
            .clamp(0.0, (src_h - 1) as f32);
        let sy0 = sy.floor() as usize;
        let sy1 = (sy0 + 1).min(src_h - 1);
        let fy = sy - sy0 as f32;
        let wy0 = 1.0 - fy;
        let wy1 = fy;
        let row0 = &rgb[sy0 * src_w * 3..(sy0 + 1) * src_w * 3];
        let row1 = &rgb[sy1 * src_w * 3..(sy1 + 1) * src_w * 3];
        let dst_off = dy * WHENET_SIZE;

        for (dx, &(o0, o1, wx0, wx1)) in x_map.iter().enumerate() {
            let w00 = wx0 * wy0;
            let w01 = wx1 * wy0;
            let w10 = wx0 * wy1;
            let w11 = wx1 * wy1;

            let d = dst_off + dx;
            // whenet_1x3x224x224_prepost expects RGB in [0, 255].
            plane_r[d] = row0[o0] as f32 * w00
                + row0[o1] as f32 * w01
                + row1[o0] as f32 * w10
                + row1[o1] as f32 * w11;
            plane_g[d] = row0[o0 + 1] as f32 * w00
                + row0[o1 + 1] as f32 * w01
                + row1[o0 + 1] as f32 * w10
                + row1[o1 + 1] as f32 * w11;
            plane_b[d] = row0[o0 + 2] as f32 * w00
                + row0[o1 + 2] as f32 * w01
                + row1[o0 + 2] as f32 * w10
                + row1[o1 + 2] as f32 * w11;
        }
    }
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

/// Rejects non-face skin blobs (hands, forearms, shadows) using aspect ratio and
/// invariant 5-keypoint facial anatomy (eye spacing, uprightness, nose/mouth alignment).
pub fn is_plausible_face_px(x1: f32, y1: f32, x2: f32, y2: f32, kps: &[[f32; 2]; 5]) -> bool {
    let bw = x2 - x1;
    let bh = y2 - y1;
    if bw < 20.0 || bh < 20.0 {
        return false;
    }
    let aspect = bw / bh;
    if !(0.45..=1.85).contains(&aspect) {
        return false;
    }

    let pad_x = bw * 0.15;
    let pad_y = bh * 0.15;
    for pt in kps {
        if !pt[0].is_finite()
            || !pt[1].is_finite()
            || pt[0] < x1 - pad_x
            || pt[0] > x2 + pad_x
            || pt[1] < y1 - pad_y
            || pt[1] > y2 + pad_y
        {
            return false;
        }
    }

    let re = kps[0];
    let le = kps[1];
    let nose = kps[2];
    let rm = kps[3];
    let lm = kps[4];

    let eye_dx = le[0] - re[0];
    let eye_dy = le[1] - re[1];
    let eye_dist = eye_dx.hypot(eye_dy);
    if eye_dist < bw * 0.15 || eye_dist > bw * 0.78 {
        return false;
    }
    // Eyes must not be inverted horizontally (upside-down landmarks).
    if eye_dx < -0.35 * eye_dist {
        return false;
    }

    let mouth_dist = (lm[0] - rm[0]).hypot(lm[1] - rm[1]);
    if mouth_dist < bw * 0.12 || mouth_dist > bw * 0.88 {
        return false;
    }

    let ux = eye_dx / eye_dist;
    let uy = eye_dy / eye_dist;
    let nx = -uy;
    let ny = ux;
    let eye_mid = [0.5 * (re[0] + le[0]), 0.5 * (re[1] + le[1])];
    let mouth_mid = [0.5 * (rm[0] + lm[0]), 0.5 * (rm[1] + lm[1])];

    let mouth_down = (mouth_mid[0] - eye_mid[0]) * nx + (mouth_mid[1] - eye_mid[1]) * ny;
    if mouth_down < bh * 0.18 {
        return false;
    }
    let nose_down = (nose[0] - eye_mid[0]) * nx + (nose[1] - eye_mid[1]) * ny;
    if nose_down < -bh * 0.08 || nose_down > mouth_down + bh * 0.08 {
        return false;
    }

    true
}

/// Merges split cheek/jawline phantom detections into a steeply turned primary head (`|yaw| >= 35°`).
pub(crate) fn filter_profile_split_faces(faces: &mut Vec<DetectedFace>, primary_yaw: f64) {
    if faces.len() < 2 || primary_yaw.abs() < 35.0 {
        return;
    }
    let Some(pidx) = faces
        .iter()
        .enumerate()
        .max_by(|(_, a), (_, b)| a.sample.area.total_cmp(&b.sample.area))
        .map(|(i, _)| i)
    else {
        return;
    };
    let [px, py, pw, ph] = faces[pidx].box_norm;
    let pcx = px + pw * 0.5;
    let pcy = py + ph * 0.5;

    let mut idx = 0usize;
    faces.retain(|f| {
        let keep = if idx == pidx {
            true
        } else {
            let [fx, fy, fw, fh] = f.box_norm;
            let fcx = fx + fw * 0.5;
            let fcy = fy + fh * 0.5;
            let max_w = pw.max(fw);
            let max_h = ph.max(fh);
            !((fcx - pcx).abs() < 0.78 * max_w && (fcy - pcy).abs() < 0.55 * max_h)
        };
        idx += 1;
        keep
    });
}

fn nms_into(boxes: &mut [RawDetection], iou_thresh: f32, kept: &mut Vec<RawDetection>) {
    boxes.sort_by(|a, b| b.score.total_cmp(&a.score));
    kept.clear();
    for &candidate in boxes.iter() {
        let suppressed = kept
            .iter()
            .any(|other| same_head_overlap(&candidate, other, iou_thresh));
        if !suppressed {
            kept.push(candidate);
            if kept.len() >= 16 {
                break;
            }
        }
    }
}

#[cfg(test)]
fn nms(mut boxes: Vec<RawDetection>, iou_thresh: f32) -> Vec<RawDetection> {
    let mut kept = Vec::new();
    nms_into(&mut boxes, iou_thresh, &mut kept);
    kept
}

fn same_head_overlap(a: &RawDetection, b: &RawDetection, iou_thresh: f32) -> bool {
    let ix1 = a.x1.max(b.x1);
    let iy1 = a.y1.max(b.y1);
    let ix2 = a.x2.min(b.x2);
    let iy2 = a.y2.min(b.y2);
    let inter = (ix2 - ix1).max(0.0) * (iy2 - iy1).max(0.0);
    let area_a = ((a.x2 - a.x1) * (a.y2 - a.y1)).max(1e-6);
    let area_b = ((b.x2 - b.x1) * (b.y2 - b.y1)).max(1e-6);

    if inter > 0.0 {
        let iou = inter / (area_a + area_b - inter).max(1e-6);
        let iom = inter / area_a.min(area_b);
        if iou > iou_thresh || iom > NMS_IOM_THRESHOLD {
            return true;
        }
    }

    let cx_a = 0.5 * (a.x1 + a.x2);
    let cy_a = 0.5 * (a.y1 + a.y2);
    let cx_b = 0.5 * (b.x1 + b.x2);
    let cy_b = 0.5 * (b.y1 + b.y2);
    let max_w = (a.x2 - a.x1).max(b.x2 - b.x1);
    let max_h = (a.y2 - a.y1).max(b.y2 - b.y1);
    (cx_a - cx_b).abs() < 0.55 * max_w && (cy_a - cy_b).abs() < 0.50 * max_h
}

pub fn l2_normalize(v: &mut [f32]) {
    let norm = v.iter().map(|&x| x * x).sum::<f32>().sqrt();
    if norm > 1e-8 {
        for x in v.iter_mut() {
            *x /= norm;
        }
    }
}

/// Computes a 2D similarity transform `[a, b, tx, ty]` mapping `src -> dst` via closed-form least squares:
/// `dst_x = a * src_x - b * src_y + tx`, `dst_y = b * src_x + a * src_y + ty`.
fn similarity_transform_2d(src: &[[f64; 2]; 5], dst: &[[f64; 2]; 5]) -> [f64; 4] {
    let mut sx_mean = 0.0;
    let mut sy_mean = 0.0;
    let mut dx_mean = 0.0;
    let mut dy_mean = 0.0;
    for i in 0..5 {
        sx_mean += src[i][0];
        sy_mean += src[i][1];
        dx_mean += dst[i][0];
        dy_mean += dst[i][1];
    }
    sx_mean /= 5.0;
    sy_mean /= 5.0;
    dx_mean /= 5.0;
    dy_mean /= 5.0;

    let mut denom = 0.0;
    let mut num_a = 0.0;
    let mut num_b = 0.0;
    for i in 0..5 {
        let sx = src[i][0] - sx_mean;
        let sy = src[i][1] - sy_mean;
        let dx = dst[i][0] - dx_mean;
        let dy = dst[i][1] - dy_mean;
        denom += sx * sx + sy * sy;
        num_a += sx * dx + sy * dy;
        num_b += sx * dy - sy * dx;
    }

    if denom < 1e-8 {
        return [1.0, 0.0, dx_mean - sx_mean, dy_mean - sy_mean];
    }
    let a = num_a / denom;
    let b = num_b / denom;
    let tx = dx_mean - (a * sx_mean - b * sy_mean);
    let ty = dy_mean - (b * sx_mean + a * sy_mean);
    [a, b, tx, ty]
}

fn fill_aligned_face_112(
    rgb: &[u8],
    src_w: usize,
    src_h: usize,
    kps_norm: &[[f32; 2]; 5],
    tensor: &mut Array4<f32>,
) {
    let mut src_pts = [[0.0f64; 2]; 5];
    for i in 0..5 {
        src_pts[i] = [
            kps_norm[i][0] as f64 * src_w as f64,
            kps_norm[i][1] as f64 * src_h as f64,
        ];
    }

    let [a, b, tx, ty] = similarity_transform_2d(&src_pts, &ARCFACE_DST_112);
    let det = (a * a + b * b).max(1e-8);
    let inv_a = a / det;
    let inv_b = b / det;

    for dy in 0..EMBED_SIZE {
        let vy = dy as f64 - ty;
        for dx in 0..EMBED_SIZE {
            let ux = dx as f64 - tx;
            let sx = inv_a * ux + inv_b * vy;
            let sy = -inv_b * ux + inv_a * vy;

            if sx < 0.0 || sy < 0.0 || sx >= (src_w - 1) as f64 || sy >= (src_h - 1) as f64 {
                tensor[[0, 0, dy, dx]] = 0.0;
                tensor[[0, 1, dy, dx]] = 0.0;
                tensor[[0, 2, dy, dx]] = 0.0;
                continue;
            }

            let sx0 = sx.floor() as usize;
            let sy0 = sy.floor() as usize;
            let sx1 = (sx0 + 1).min(src_w - 1);
            let sy1 = (sy0 + 1).min(src_h - 1);
            let fx = (sx - sx0 as f64) as f32;
            let fy = (sy - sy0 as f64) as f32;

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
            let bl = rgb[i00 + 2] as f32 * w00
                + rgb[i01 + 2] as f32 * w01
                + rgb[i10 + 2] as f32 * w10
                + rgb[i11 + 2] as f32 * w11;

            // Qualcomm AI Hub MobileFaceNet graph bakes normalize_image_torchvision internally,
            // so its input expects RGB floats scaled to [0.0, 1.0].
            tensor[[0, 0, dy, dx]] = r / 255.0;
            tensor[[0, 1, dy, dx]] = g / 255.0;
            tensor[[0, 2, dy, dx]] = bl / 255.0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_models_load_and_whenet_infers_cleanly() {
        let mut detector = FaceDetector::new().expect("YuNet, WHENet, and MobileFaceNet should load");
        let blank = vec![128u8; 640 * 480 * 3];

        let active_faces = detector
            .detect(&blank, 640, 480, false)
            .expect("320x320 detect failed");
        assert!(active_faces.is_empty());

        let resting_faces = detector
            .detect(&blank, 640, 480, true)
            .expect("320x320 resting detect failed");
        assert!(resting_faces.is_empty());

        // Exercise WHENet crop inference directly on a synthetic box.
        let dummy_box = RawDetection {
            x1: 220.0,
            y1: 140.0,
            x2: 420.0,
            y2: 340.0,
            score: 0.99,
            kps: [[280.0, 200.0], [360.0, 200.0], [320.0, 240.0], [290.0, 290.0], [350.0, 290.0]],
        };
        fill_whenet_crop(&blank, 640, 480, &dummy_box, &mut detector.whenet_tensor);
        let whenet_ref = TensorRef::from_array_view(&detector.whenet_tensor).unwrap();
        let out = detector.whenet.run(ort::inputs![whenet_ref]).unwrap();
        let (_, pose) = out[0].try_extract_tensor::<f32>().unwrap();
        assert!(pose.len() >= 3);
        let (yaw, pitch, roll) = map_whenet_pose_to_sideeye(pose[0], pose[1], pose[2]);
        assert!(yaw.is_finite() && pitch.is_finite() && roll.is_finite());
    }

    #[test]
    fn nose_offset_ratio_stays_under_threshold_when_centered() {
        let centered = [
            [280.0, 200.0],
            [360.0, 200.0],
            [322.0, 240.0],
            [295.0, 280.0],
            [345.0, 280.0],
        ];
        let (h, v) = nose_offset_ratios(&centered);
        assert!(h.abs() < PRIMARY_NOSE_OFFSET_SKIP_RATIO);
        assert!(v.abs() < PRIMARY_VERT_OFFSET_SKIP_RATIO);

        let turned = [
            [280.0, 200.0],
            [360.0, 200.0],
            [344.0, 240.0],
            [295.0, 280.0],
            [345.0, 280.0],
        ];
        let (ht, _) = nose_offset_ratios(&turned);
        assert!(ht.abs() >= PRIMARY_NOSE_OFFSET_SKIP_RATIO);
    }

    #[test]
    fn whenet_sign_mapping_matches_sideeye_core() {
        let (yaw, pitch, roll) = map_whenet_pose_to_sideeye(25.0, -5.0, 12.0);
        assert_eq!(yaw, -25.0);
        assert_eq!(pitch, -12.0);
        assert_eq!(roll, -5.0);
    }

    #[test]
    fn mobilefacenet_loads_and_outputs_l2_normalized_embedding() {
        let mut detector = FaceDetector::new().expect("models should load");
        {
            let embedder = detector.ensure_embedder().expect("embedder should load");
            for (i, inp) in embedder.inputs().iter().enumerate() {
                println!("Embedder input[{i}]: {} {:?}", inp.name(), inp.dtype());
            }
            for (i, out) in embedder.outputs().iter().enumerate() {
                println!("Embedder output[{i}]: {} {:?}", out.name(), out.dtype());
            }
        }
        let frame = vec![160u8; 640 * 480 * 3];
        let kps = [
            [0.42f32, 0.38],
            [0.58, 0.38],
            [0.50, 0.50],
            [0.44, 0.62],
            [0.56, 0.62],
        ];
        let emb = detector
            .embed_face(&frame, 640, 480, &kps)
            .expect("embed_face failed");
        assert_eq!(emb.len(), 128);
        let norm: f32 = emb.iter().map(|x| x * x).sum::<f32>().sqrt();
        assert!((norm - 1.0).abs() < 1e-4, "expected unit norm, got {norm}");

        // Confirm batch independence: distinct frames produce distinct embeddings (cos < 0.999)
        let mut frame2 = vec![40u8; 640 * 480 * 3];
        for i in (0..frame2.len()).step_by(6) {
            frame2[i] = 220;
        }
        let emb2 = detector
            .embed_face(&frame2, 640, 480, &kps)
            .expect("embed_face2 failed");
        let sim: f32 = emb.iter().zip(emb2.iter()).map(|(a, b)| a * b).sum();
        assert!(sim < 0.99, "expected distinct inputs to yield distinct embeddings, got {sim}");
    }

    #[test]
    fn similarity_transform_recovers_rotation_scale_and_translation() {
        let angle = 0.25f64;
        let scale = 2.4f64;
        let tx = 140.0;
        let ty = 60.0;
        let mut src = [[0.0f64; 2]; 5];
        for i in 0..5 {
            let x = ARCFACE_DST_112[i][0];
            let y = ARCFACE_DST_112[i][1];
            src[i] = [
                scale * (angle.cos() * x - angle.sin() * y) + tx,
                scale * (angle.sin() * x + angle.cos() * y) + ty,
            ];
        }
        let [a, b, rtx, rty] = similarity_transform_2d(&src, &ARCFACE_DST_112);
        for i in 0..5 {
            let px = a * src[i][0] - b * src[i][1] + rtx;
            let py = b * src[i][0] + a * src[i][1] + rty;
            assert!((px - ARCFACE_DST_112[i][0]).abs() < 1e-6);
            assert!((py - ARCFACE_DST_112[i][1]).abs() < 1e-6);
        }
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

    #[test]
    fn plausible_face_rejects_hands_inverted_kps_and_extreme_aspect_ratios() {
        let valid_kps = [
            [260.0, 200.0],
            [320.0, 200.0],
            [290.0, 232.0],
            [268.0, 268.0],
            [312.0, 268.0],
        ];
        assert!(is_plausible_face_px(220.0, 150.0, 360.0, 320.0, &valid_kps));

        // 35-deg tilted valid face should still pass.
        let tilted_kps = [
            [260.0, 190.0],
            [315.0, 228.0],
            [274.0, 236.0],
            [248.0, 256.0],
            [288.0, 282.0],
        ];
        assert!(is_plausible_face_px(220.0, 150.0, 360.0, 320.0, &tilted_kps));

        // Narrow tall forearm/hand box (aspect < 0.45) rejected.
        assert!(!is_plausible_face_px(220.0, 100.0, 260.0, 320.0, &valid_kps));

        // Wide palm box (aspect > 1.85) rejected.
        assert!(!is_plausible_face_px(100.0, 200.0, 420.0, 320.0, &valid_kps));

        // Inverted mouth-above-eyes phantom hand landmarks rejected.
        let inverted_kps = [
            [260.0, 270.0],
            [320.0, 270.0],
            [290.0, 235.0],
            [268.0, 190.0],
            [312.0, 190.0],
        ];
        assert!(!is_plausible_face_px(220.0, 150.0, 360.0, 320.0, &inverted_kps));

        // Collapsed eye spacing (hand knuckles) rejected.
        let collapsed_eyes = [
            [288.0, 200.0],
            [294.0, 200.0],
            [290.0, 232.0],
            [268.0, 268.0],
            [312.0, 268.0],
        ];
        assert!(!is_plausible_face_px(220.0, 150.0, 360.0, 320.0, &collapsed_eyes));
    }

    #[test]
    fn nms_suppresses_nested_and_shifted_same_head_boxes() {
        let kps = [
            [260.0, 200.0],
            [320.0, 200.0],
            [290.0, 232.0],
            [268.0, 268.0],
            [312.0, 268.0],
        ];
        // Larger head box (140x180) + nested tighter stride-8 turned-face box (80x95):
        // IoU = 7600 / 25200 = 0.30 (misses old IoU > 0.3 threshold!) but IoM = 1.0!
        let large_head = RawDetection {
            x1: 200.0,
            y1: 140.0,
            x2: 340.0,
            y2: 320.0,
            score: 0.88,
            kps,
        };
        let nested_profile = RawDetection {
            x1: 230.0,
            y1: 165.0,
            x2: 310.0,
            y2: 260.0,
            score: 0.72,
            kps,
        };
        let kept_nested = nms(vec![large_head, nested_profile], 0.3);
        assert_eq!(kept_nested.len(), 1);

        // Two genuinely separate people standing side-by-side stay 2 detections.
        let second_person = RawDetection {
            x1: 420.0,
            y1: 145.0,
            x2: 540.0,
            y2: 295.0,
            score: 0.82,
            kps,
        };
        let kept_two = nms(vec![large_head, second_person], 0.3);
        assert_eq!(kept_two.len(), 2);
    }

    #[test]
    fn filter_profile_split_faces_merges_partial_cheek_box_on_steep_turn() {
        let kps = [[0.35, 0.30]; 5];
        let primary = DetectedFace {
            sample: FaceSample::new(48.0, 2.0, 0.30 * 0.42),
            box_norm: [0.25, 0.20, 0.30, 0.42],
            kps_norm: kps,
        };
        let phantom_cheek = DetectedFace {
            sample: FaceSample::new(10.0, 0.0, 0.16 * 0.28),
            box_norm: [0.46, 0.24, 0.16, 0.28],
            kps_norm: kps,
        };
        let real_intruder = DetectedFace {
            sample: FaceSample::new(0.0, 0.0, 0.18 * 0.24),
            box_norm: [0.75, 0.20, 0.18, 0.24],
            kps_norm: kps,
        };

        let mut split_only = vec![primary.clone(), phantom_cheek.clone()];
        filter_profile_split_faces(&mut split_only, 48.0);
        assert_eq!(split_only.len(), 1, "phantom cheek box must merge into steep-turn primary");

        let mut with_real_intruder = vec![primary, phantom_cheek, real_intruder];
        filter_profile_split_faces(&mut with_real_intruder, 48.0);
        assert_eq!(with_real_intruder.len(), 2, "real distant secondary viewer must remain");
    }

    #[test]
    fn lazy_embedder_unloads_and_reloads_on_demand() {
        let mut det = FaceDetector::new().expect("YuNet and WHENet should load");
        assert!(
            !det.has_embedder_loaded(),
            "MobileFaceNet must stay unloaded until auth or enrollment needs it"
        );
        let frame = vec![128u8; 640 * 480 * 3];
        let kps = [
            [0.42f32, 0.38],
            [0.58, 0.38],
            [0.50, 0.50],
            [0.44, 0.62],
            [0.56, 0.62],
        ];
        let _ = det.embed_face(&frame, 640, 480, &kps).expect("embed loads lazily");
        assert!(det.has_embedder_loaded());
        det.unload_embedder();
        assert!(!det.has_embedder_loaded());
    }

    #[test]
    fn fast_yunet_tensor_fill_and_centered_whenet_gate_behave_accurately() {
        assert!(!should_run_primary_whenet(false, true, false, false, false, 0.05, 0.05));
        assert!(should_run_primary_whenet(false, true, false, false, false, 0.20, 0.05));
        assert!(should_run_primary_whenet(true, false, false, false, false, 0.0, 0.0));

        let mut rgb = vec![0u8; 320 * 240 * 3];
        for y in 0..240usize {
            for x in 0..320usize {
                let i = (y * 320 + x) * 3;
                rgb[i] = (x % 256) as u8;
                rgb[i + 1] = (y % 256) as u8;
                rgb[i + 2] = ((x + y) % 256) as u8;
            }
        }
        let mut t = Array4::<f32>::zeros((1, 3, 320, 320));
        let scale = fill_yunet_bgr_tensor(&rgb, 320, 240, 320, 320, &mut t);
        assert!((scale - 1.0).abs() < 1e-6);
        assert_eq!(t[[0, 0, 10, 20]], ((20 + 10) % 256) as f32);
        assert_eq!(t[[0, 1, 10, 20]], 10.0);
        assert_eq!(t[[0, 2, 10, 20]], 20.0);
        assert_eq!(t[[0, 0, 300, 100]], 0.0);
    }
}
