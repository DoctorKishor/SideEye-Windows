use ndarray::Array4;
use ort::environment::Environment;
use ort::ep::{DirectML, CPU};
use ort::session::builder::GraphOptimizationLevel;
use ort::session::Session;
use ort::value::TensorRef;
use sideeye_core::FaceSample;

static YUNET_ONNX: &[u8] = include_bytes!("../assets/yunet.onnx");
static WHENET_ONNX: &[u8] = include_bytes!("../assets/whenet.onnx");

const MIN_CONFIDENCE: f32 = 0.5;
const NMS_IOU_THRESHOLD: f32 = 0.3;
const WHENET_SIZE: usize = 224;

#[derive(Debug, Clone, PartialEq)]
pub struct DetectedFace {
    pub sample: FaceSample,
    /// Normalized bounding box `[x, y, width, height]` with top-left origin in `[0.0, 1.0]`.
    pub box_norm: [f32; 4],
}

#[derive(Debug, Clone, Copy)]
struct RawBox {
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
    score: f32,
}

pub struct FaceDetector {
    _env: Environment,
    yunet: Session,
    whenet: Session,
    yunet_width: usize,
    yunet_height: usize,
    using_directml: bool,
}

impl FaceDetector {
    pub fn new() -> Result<Self, String> {
        let env = ort::init()
            .with_name("sideeye")
            .build()
            .map_err(|e| format!("ort init failed: {e}"))?;

        let mut using_directml = true;
        let yunet = Self::build_session(&env, YUNET_ONNX, true).or_else(|_| {
            using_directml = false;
            Self::build_session(&env, YUNET_ONNX, false)
        })?;
        let whenet = Self::build_session(&env, WHENET_ONNX, using_directml)
            .or_else(|_| Self::build_session(&env, WHENET_ONNX, false))?;

        let (yunet_width, yunet_height) = Self::resolve_yunet_size(&yunet);
        Ok(Self {
            _env: env,
            yunet,
            whenet,
            yunet_width,
            yunet_height,
            using_directml,
        })
    }

    pub fn is_using_directml(&self) -> bool {
        self.using_directml
    }

    pub fn yunet_input_size(&self) -> (usize, usize) {
        (self.yunet_width, self.yunet_height)
    }

    fn build_session(env: &Environment, bytes: &[u8], try_directml: bool) -> Result<Session, String> {
        let builder = Session::builder(env)
            .map_err(|e| format!("ort session builder failed: {e}"))?
            .with_optimization_level(GraphOptimizationLevel::Level3)
            .map_err(|e| format!("ort opt level failed: {e}"))?;

        let mut builder = if try_directml {
            builder
                .with_execution_providers([DirectML::default().build(), CPU::default().build()])
                .map_err(|e| format!("ort EP setup failed: {e}"))?
        } else {
            builder
                .with_execution_providers([CPU::default().build()])
                .map_err(|e| format!("ort CPU EP setup failed: {e}"))?
        };

        builder
            .commit_from_memory(bytes)
            .map_err(|e| format!("ort commit_from_memory failed: {e}"))
    }

    fn resolve_yunet_size(session: &Session) -> (usize, usize) {
        if let Some(input) = session.inputs().first() {
            if let Some(shape) = input.dtype().tensor_shape() {
                if shape.len() == 4 {
                    let h = shape[2];
                    let w = shape[3];
                    if h > 0 && w > 0 {
                        return (w as usize, h as usize);
                    }
                }
            }
        }
        (640, 640)
    }

    /// Detects faces in an tightly packed RGB24 image (`width * height * 3` bytes).
    pub fn detect(&mut self, rgb: &[u8], width: u32, height: u32) -> Result<Vec<DetectedFace>, String> {
        if width == 0 || height == 0 || rgb.len() < (width as usize * height as usize * 3) {
            return Ok(Vec::new());
        }

        let (input_tensor, scale) =
            prepare_yunet_bgr_tensor(rgb, width as usize, height as usize, self.yunet_width, self.yunet_height);

        let input_ref = TensorRef::from_array_view(&input_tensor)
            .map_err(|e| format!("yunet TensorRef error: {e}"))?;
        let outputs = self
            .yunet
            .run(ort::inputs![input_ref])
            .map_err(|e| format!("yunet inference failed: {e}"))?;

        let mut raw_boxes = Vec::new();
        for stride in [8usize, 16, 32] {
            let cls_name = format!("cls_{stride}");
            let obj_name = format!("obj_{stride}");
            let bbox_name = format!("bbox_{stride}");

            let Some(cls_val) = outputs.get(cls_name.as_str()) else {
                continue;
            };
            let Some(obj_val) = outputs.get(obj_name.as_str()) else {
                continue;
            };
            let Some(bbox_val) = outputs.get(bbox_name.as_str()) else {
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

            decode_yunet_stride(
                cls_data,
                obj_data,
                bbox_data,
                stride,
                self.yunet_width,
                self.yunet_height,
                scale,
                width as f32,
                height as f32,
                MIN_CONFIDENCE,
                &mut raw_boxes,
            );
        }

        let kept = nms(raw_boxes, NMS_IOU_THRESHOLD);
        let mut detected = Vec::with_capacity(kept.len());
        let src_w = width as f32;
        let src_h = height as f32;

        for b in kept {
            let crop_tensor = prepare_whenet_crop(rgb, width as usize, height as usize, &b);
            let whenet_ref = TensorRef::from_array_view(&crop_tensor)
                .map_err(|e| format!("whenet TensorRef error: {e}"))?;
            let pose_out = self
                .whenet
                .run(ort::inputs![whenet_ref])
                .map_err(|e| format!("whenet inference failed: {e}"))?;

            let (_, pose_data) = pose_out[0]
                .try_extract_tensor::<f32>()
                .map_err(|e| format!("whenet output extract failed: {e}"))?;

            let (yaw, pitch, roll) = if pose_data.len() >= 3 {
                map_whenet_pose_to_sideeye(pose_data[0], pose_data[1], pose_data[2])
            } else {
                (0.0, 0.0, 0.0)
            };

            let nx = (b.x1 / src_w).clamp(0.0, 1.0);
            let ny = (b.y1 / src_h).clamp(0.0, 1.0);
            let nw = ((b.x2 - b.x1) / src_w).clamp(0.0, 1.0 - nx);
            let nh = ((b.y2 - b.y1) / src_h).clamp(0.0, 1.0 - ny);
            let area = (nw * nh) as f64;

            detected.push(DetectedFace {
                sample: FaceSample::new(yaw, pitch, area).with_roll(roll),
                box_norm: [nx, ny, nw, nh],
            });
        }

        Ok(detected)
    }
}

/// Maps `whenet_1x3x224x224_prepost.onnx` raw `[yaw, roll, pitch]` degrees into SideEyeCore's
/// convention (`+yaw` = viewer turning left, `+pitch` = viewer tilting down).
pub fn map_whenet_pose_to_sideeye(whenet_yaw: f32, whenet_roll: f32, whenet_pitch: f32) -> (f64, f64, f64) {
    (-whenet_yaw as f64, -whenet_pitch as f64, whenet_roll as f64)
}

fn prepare_yunet_bgr_tensor(
    rgb: &[u8],
    src_w: usize,
    src_h: usize,
    dst_w: usize,
    dst_h: usize,
) -> (Array4<f32>, f32) {
    let scale = (dst_w as f32 / src_w as f32).min(dst_h as f32 / src_h as f32);
    let scaled_w = ((src_w as f32 * scale).round() as usize).clamp(1, dst_w);
    let scaled_h = ((src_h as f32 * scale).round() as usize).clamp(1, dst_h);

    let mut tensor = Array4::<f32>::zeros((1, 3, dst_h, dst_w));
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

            let r = rgb[i00] as f32 * w00 + rgb[i01] as f32 * w01 + rgb[i10] as f32 * w10 + rgb[i11] as f32 * w11;
            let g = rgb[i00 + 1] as f32 * w00 + rgb[i01 + 1] as f32 * w01 + rgb[i10 + 1] as f32 * w10 + rgb[i11 + 1] as f32 * w11;
            let b = rgb[i00 + 2] as f32 * w00 + rgb[i01 + 2] as f32 * w01 + rgb[i10 + 2] as f32 * w10 + rgb[i11 + 2] as f32 * w11;

            // YuNet expects BGR in [0, 255].
            tensor[[0, 0, dy, dx]] = b;
            tensor[[0, 1, dy, dx]] = g;
            tensor[[0, 2, dy, dx]] = r;
        }
    }
    (tensor, scale)
}

fn prepare_whenet_crop(rgb: &[u8], src_w: usize, src_h: usize, b: &RawBox) -> Array4<f32> {
    let bw = (b.x2 - b.x1).max(1.0);
    let bh = (b.y2 - b.y1).max(1.0);
    let x_min = (b.x1 - bw * 0.2).max(0.0);
    let x_max = (b.x2 + bw * 0.2).min(src_w as f32);
    let y_min = (b.y1 - bh * 0.1).max(0.0);
    let y_max = (b.y2 + bh * 0.1).min(src_h as f32);

    let crop_w = (x_max - x_min).max(1.0);
    let crop_h = (y_max - y_min).max(1.0);

    let mut tensor = Array4::<f32>::zeros((1, 3, WHENET_SIZE, WHENET_SIZE));
    for dy in 0..WHENET_SIZE {
        let sy = (y_min + (dy as f32 + 0.5) * crop_h / WHENET_SIZE as f32 - 0.5)
            .clamp(0.0, (src_h - 1) as f32);
        let sy0 = sy.floor() as usize;
        let sy1 = (sy0 + 1).min(src_h - 1);
        let fy = sy - sy0 as f32;

        for dx in 0..WHENET_SIZE {
            let sx = (x_min + (dx as f32 + 0.5) * crop_w / WHENET_SIZE as f32 - 0.5)
                .clamp(0.0, (src_w - 1) as f32);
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

            let r = rgb[i00] as f32 * w00 + rgb[i01] as f32 * w01 + rgb[i10] as f32 * w10 + rgb[i11] as f32 * w11;
            let g = rgb[i00 + 1] as f32 * w00 + rgb[i01 + 1] as f32 * w01 + rgb[i10 + 1] as f32 * w10 + rgb[i11 + 1] as f32 * w11;
            let b = rgb[i00 + 2] as f32 * w00 + rgb[i01 + 2] as f32 * w01 + rgb[i10 + 2] as f32 * w10 + rgb[i11 + 2] as f32 * w11;

            // whenet_1x3x224x224_prepost expects RGB in [0, 255].
            tensor[[0, 0, dy, dx]] = r;
            tensor[[0, 1, dy, dx]] = g;
            tensor[[0, 2, dy, dx]] = b;
        }
    }
    tensor
}

#[allow(clippy::too_many_arguments)]
fn decode_yunet_stride(
    cls: &[f32],
    obj: &[f32],
    bbox: &[f32],
    stride: usize,
    input_w: usize,
    input_h: usize,
    scale: f32,
    src_w: f32,
    src_h: f32,
    conf_thresh: f32,
    out: &mut Vec<RawBox>,
) {
    let cols = input_w / stride;
    let rows = input_h / stride;
    let total = rows * cols;
    if cls.len() < total || obj.len() < total || bbox.len() < total * 4 {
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
            if x2 > x1 && y2 > y1 {
                out.push(RawBox {
                    x1,
                    y1,
                    x2,
                    y2,
                    score,
                });
            }
        }
    }
}

fn nms(mut boxes: Vec<RawBox>, iou_thresh: f32) -> Vec<RawBox> {
    boxes.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut kept: Vec<RawBox> = Vec::new();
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

fn iou(a: &RawBox, b: &RawBox) -> f32 {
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
    fn embedded_models_load_and_infer_cleanly() {
        let mut detector = FaceDetector::new().expect("embedded models should load");
        let (w, h) = detector.yunet_input_size();
        assert!(w > 0 && h > 0);
        println!(
            "YuNet input: {}x{}, DirectML: {}",
            w,
            h,
            detector.is_using_directml()
        );
        for (i, inp) in detector.yunet.inputs().iter().enumerate() {
            println!("YuNet input[{i}]: {} {:?}", inp.name(), inp.dtype());
        }
        for (i, out) in detector.yunet.outputs().iter().enumerate() {
            println!("YuNet output[{i}]: {} {:?}", out.name(), out.dtype());
        }
        for (i, inp) in detector.whenet.inputs().iter().enumerate() {
            println!("WHENet input[{i}]: {} {:?}", inp.name(), inp.dtype());
        }
        for (i, out) in detector.whenet.outputs().iter().enumerate() {
            println!("WHENet output[{i}]: {} {:?}", out.name(), out.dtype());
        }

        // Synthetic blank 640x480 frame should produce 0 faces without error.
        let blank = vec![128u8; 640 * 480 * 3];
        let faces = detector.detect(&blank, 640, 480).expect("detect failed");
        assert!(faces.is_empty());
    }

    #[test]
    fn yunet_decoder_and_nms_filter_and_suppress() {
        // Synthetic 16x16 grid with stride 8 -> 2x2 cells.
        let cls = [0.2f32, 0.9, 0.9, 0.1];
        let obj = [0.9f32, 0.9, 0.85, 0.9];
        // Cell (1, 0) and overlapping cell (0, 1) -> shifted slightly.
        let bbox = [
            0.0, 0.0, 0.0, 0.0, // low cls
            0.5, 0.5, 1.5, 1.5, // high score
            1.4, -0.4, 1.5, 1.5, // heavily overlapping slightly lower score
            0.0, 0.0, 0.0, 0.0, // low cls
        ];
        let mut raw = Vec::new();
        decode_yunet_stride(&cls, &obj, &bbox, 8, 16, 16, 1.0, 16.0, 16.0, 0.5, &mut raw);
        assert_eq!(raw.len(), 2);
        let kept = nms(raw, 0.3);
        assert_eq!(kept.len(), 1);
        assert!(kept[0].score > 0.85);
    }

    #[test]
    fn whenet_sign_mapping_matches_sideeye_core() {
        let (yaw, pitch, roll) = map_whenet_pose_to_sideeye(25.0, -5.0, 12.0);
        assert_eq!(yaw, -25.0);
        assert_eq!(pitch, -12.0);
        assert_eq!(roll, -5.0);
    }
}
