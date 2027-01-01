use super::*;
use crate::Model;
use serde_json::Value;
use std::{
    collections::HashMap,
    io::Write,
    path::Path,
    process::{Command, Stdio},
};

#[test]
fn detects_only_three_adjacent_copies_spanning_at_least_six_tokens() {
    assert!(!repeated_suffix(&[]));
    assert!(!repeated_suffix(&[1; 5]));
    assert!(repeated_suffix(&[1; 6]));
    assert!(!repeated_suffix(&[1, 2, 3, 1, 2, 3]));
    assert!(repeated_suffix(&[9, 1, 2, 1, 2, 1, 2]));
    assert!(repeated_suffix(&[1, 2, 3].repeat(3)));
    assert!(repeated_suffix(&(1..=128).collect::<Vec<_>>().repeat(3)));
    assert!(!repeated_suffix(&[1, 2, 1, 2, 1, 2, 3]));
    assert!(!repeated_suffix(&[1, 2, 3, 1, 2, 4, 1, 2, 3]));
}

#[test]
fn guard_preserves_normal_generation_and_prioritizes_eos() {
    let ids = [1, 2, 1, 2, 1, 2];
    let guarded = GenerationMode::Guarded;
    assert_eq!(guarded.stop(4, &ids, 0), None);
    assert_eq!(guarded.stop(3, &ids, 0), Some(StopReason::Repetition));
    assert_eq!(guarded.stop(3, &ids, 2), Some(StopReason::Eos));
    assert_eq!(GenerationMode::Mozilla.stop(3, &ids, 0), None);
    assert_eq!(GenerationMode::Mozilla.limit(128), 256);
    assert_eq!(guarded.limit(128), 384);
}

#[test]
#[ignore = "requires the pinned es-en set"]
fn decoder_reaches_the_last_extended_position() {
    struct Distinct;
    impl Observe for Distinct {
        fn prefix(&self, step: usize) -> Option<u32> {
            Some(1000 + step as u32)
        }
    }
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../references/models/es-en");
    let model = Model::from_dir(path).unwrap();
    let mut ws = Workspace::new(&model.0);
    let ids = [0, 1, 2, 3, 4, 5, 6, 7];
    let mut search = Search {
        model: &model.0,
        projection: &projection(&model.0.net, &ids),
        ids: &ids,
        width: MAX_SOURCE_TOKENS,
        mode: GenerationMode::Guarded,
        cancelled: &AtomicBool::new(false),
    };
    let (output, reason) = ws.translate(&[2, 0], &search, &mut Distinct).unwrap();
    assert_eq!(reason, StopReason::LengthLimit);
    assert_eq!(output.len(), 384);
    assert_eq!(output.last(), Some(&1383));
    for width in [129, 135, 159, 160, 8] {
        search.width = width;
        let (output, reason) = ws
            .translate(&vec![2; width], &search, &mut Distinct)
            .unwrap();
        assert_eq!(reason, StopReason::LengthLimit);
        assert_eq!(output.len(), width * 3);
        assert_eq!(output.last().copied(), Some(999 + (width * 3) as u32));
    }
    assert_eq!(ws.positions.len(), 480 * model.info().dimension);
}

struct Replay {
    tensors: HashMap<(usize, String), Vec<f32>>,
    reference: Vec<u32>,
    rows: usize,
    row: usize,
    failures: usize,
}
impl Observe for Replay {
    fn prefix(&self, step: usize) -> Option<u32> {
        self.reference.get(step).copied()
    }
    fn tensor(&mut self, step: usize, layer: usize, name: &str, x: &[f32]) {
        let key = if layer == 0 {
            name.to_owned()
        } else if let Some((net, suffix)) = name.split_once('_') {
            format!("{net}_l{layer}_{suffix}")
        } else {
            format!("{name}_l{layer}")
        };
        if self.rows > 1 && step != 0 {
            return;
        }
        let reference = &self.tensors[&(step, key.clone())];
        let stride = reference.len() / self.rows;
        assert!(x.len() <= stride);
        let values = &reference[self.row * stride..][..x.len()];
        let mut max = 0f32;
        let mut first = None;
        for (i, (&y, &r)) in x.iter().zip(values).enumerate() {
            let delta = (y - r).abs();
            if !(y.is_finite() && r.is_finite()) || delta > 1e-5 + 1e-4 * r.abs() {
                first.get_or_insert(i);
            }
            max = max.max(delta);
        }
        if first.is_some() {
            self.failures += 1
        }
        println!("{step} {key} max={max:e} first={first:?}");
    }
}

#[test]
#[ignore = "requires the pinned model and native driver"]
fn replay() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../references");
    let path = root.join("models/es-en");
    let model = Model::from_dir(&path).unwrap();
    let long = std::env::var_os("TR_LONG_TRACE").is_some();
    let text = if long {
        "casa".repeat(160)
    } else {
        "Hola, mundo.".to_owned()
    };
    let mut driver = Command::new(root.join("translations/inference/build/native-driver"));
    driver
        .arg(path.join("config.yaml"))
        .args(["--ids", "--trace", "-"]);
    if long {
        driver.args(["--step", "0"]);
    }
    let mut child = driver
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(child.stdin.take().unwrap(), "{}", serde_json::json!([text])).unwrap();
    let data = child.wait_with_output().unwrap();
    assert!(data.status.success());
    let response: Value = serde_json::from_slice(&data.stdout).unwrap();
    let mut tensors = HashMap::new();
    for line in data.stderr.split(|&b| b == b'\n').filter(|s| !s.is_empty()) {
        let item: Value = serde_json::from_slice(line).unwrap();
        let name = item["name"].as_str().unwrap();
        if name.ends_with("_i8") || name.ends_with("_i32") {
            continue;
        }
        let values: Vec<f32> = serde_json::from_value(item["data"].clone()).unwrap();
        tensors.insert(
            (item["step"].as_u64().unwrap() as usize, name.to_string()),
            values,
        );
    }
    let batches = response["batches"][0].as_array().unwrap();
    let row = batches.iter().position(|v| v[1] == 0).unwrap();
    let mut trace = Replay {
        tensors,
        reference: serde_json::from_value(response["target"][0][0].clone()).unwrap(),
        row,
        rows: batches.len(),
        failures: 0,
    };
    let source: Vec<u32> = serde_json::from_value(response["source"][0][0].clone()).unwrap();
    let ids: Vec<u32> = serde_json::from_value(response["candidates"][0].clone()).unwrap();
    let proj = projection(&model.0.net, &ids);
    let search = Search {
        model: &model.0,
        projection: &proj,
        ids: &ids,
        width: source.len(),
        mode: GenerationMode::Mozilla,
        cancelled: &AtomicBool::new(false),
    };
    let mut ws = Workspace::new(&model.0);
    ws.translate(&source, &search, &mut trace).unwrap();
    assert_eq!(trace.failures, 0);
    assert_eq!(
        ws.translate(&source, &search, &mut ()).unwrap().0,
        trace.reference
    );
}

#[test]
#[ignore = "requires the three pinned model sizes"]
fn encoder_key_layout_and_projection_match_reference() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../references/models");
    for name in ["da-en", "es-en", "zh-en-desktop"] {
        let mut model = Model::from_dir(root.join(name)).unwrap();
        let net = &mut std::sync::Arc::get_mut(&mut model.0).unwrap().net;
        let d = net.tgt.n;
        let h = d / 8;
        let att = &net.encoder[0].att;
        let mut block = Block::default();
        let mut kv = Kv::default();
        // Cross the transposition threshold in both directions. Include odd
        // lengths, masked padding and shorter rows after reusing a long one.
        for (n, width) in [(15, 16), (16, 16), (17, 19), (128, 128), (5, 8), (13, 15)] {
            block.resize(n * d);
            for (i, x) in block.x.iter_mut().enumerate() {
                *x = (i * 19 % 101) as f32 / 50. - 1.;
            }
            kv.prepare(&block.x, att, &mut block.scratch);
            block.attention(&kv, att, width, false);
            // Compare the compact keys with a fully padded reference matrix.
            let mut padded = kv.k.clone();
            padded.resize(width * d, 0.);
            let mut scores = vec![f32::NEG_INFINITY; width];
            let scale = (h as f32).sqrt().recip();
            for (row, (q, actual)) in block
                .query
                .chunks_exact(d)
                .zip(block.context.chunks_exact(d))
                .enumerate()
            {
                for start in (0..d).step_by(h) {
                    let head = start..start + h;
                    if width < 16 {
                        short_encoder_scores(q, &padded, head.clone(), row, scale, &mut scores);
                    } else {
                        for (key, value) in padded.chunks_exact(d).zip(&mut scores) {
                            *value = ops::dot(&q[head.clone()], &key[head.clone()]) * scale;
                        }
                    }
                    scores[n..].fill(f32::NEG_INFINITY);
                    ops::softmax(&mut scores);
                    let mut expected = [0.; 64];
                    for (&p, v) in scores.iter().zip(kv.v.chunks_exact(d)) {
                        ops::axpy(p, &v[head.clone()], &mut expected[..h]);
                    }
                    assert_eq!(actual[head], expected[..h], "{name}, n={n}, width={width}");
                }
            }
        }

        // A non-identity quantization table must still remap every selected
        // value. The direct copy path must use the recomputed full-table scale.
        let ids = [0, 7, 19, (net.tgt.k - 1) as u32];
        assert!(net.output_lookup.is_none());
        for table in [
            None,
            Some(std::array::from_fn(|i| (i as i8).saturating_add(1))),
        ] {
            net.output_lookup = table;
            let selected = projection(net, &ids);
            assert_eq!(selected.w.scale, net.output_scale);
            for (&id, row) in ids.iter().zip(selected.w.data.chunks_exact(d)) {
                let raw = &net.tgt.data[id as usize * d..][..d];
                for (&v, &q) in row.iter().zip(raw) {
                    assert_eq!(v, table.as_ref().map_or(q, |t| t[q as u8 as usize]));
                }
            }
        }
    }
}
