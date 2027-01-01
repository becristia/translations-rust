use super::*;

fn close(name: &str, values: &[f32], reference: &[f32]) {
    assert_eq!(values.len(), reference.len(), "{name}");
    let mut maximum = 0f32;
    let mut first = None;
    for (i, (&x, &r)) in values.iter().zip(reference).enumerate() {
        let error = (x - r).abs();
        maximum = maximum.max(error);
        if !x.is_finite() || !r.is_finite() || error > 1e-5 + 1e-4 * r.abs() {
            first.get_or_insert((i, x, r));
        }
    }
    println!(
        "{name} count={} max_abs={maximum:e} first_error={first:?}",
        values.len()
    );
    assert!(first.is_none(), "{name} {first:?}");
}

#[test]
fn quantization_rounding_saturation_and_dot_extremes() {
    let mut q = [0; 11];
    quantize(
        &[
            -200., -65., -64., -63.75, -0.75, -0.25, 0., 0.25, 1.25, 63.5, 1000.,
        ],
        2.,
        &mut q,
    );
    assert_eq!(q, [-128, -128, -128, -128, -2, 0, 0, 0, 2, 127, 127]);
    assert_eq!(dot_i8(&[-128; 2048], &[-128; 2048]), 1 << 25);
    assert_eq!(dot_i8(&[127; 2048], &[-128; 2048]), -33_292_288);
    assert_eq!(dot_i8(&[0; 17], &[-128; 17]), 0);
    let y = [1, 127, -128, 7, 4, 5, 21, -5, 6, 2, -3];
    let unsigned_sum: i32 = q
        .iter()
        .zip(y)
        .map(|(&x, y)| (i32::from(x) + 128) * i32::from(y))
        .sum();
    let correction = 128 * y.into_iter().map(i32::from).sum::<i32>();
    assert_eq!(dot_i8(&q, &y), unsigned_sum - correction);
}

#[test]
fn column_major_projection_subset_and_bias() {
    let mut layer = Linear {
        w: Matrix {
            k: 3,
            n: 3,
            data: vec![2, 0, -4, 0, -2, 4, -6, 0, 2].into(),
            scale: 2.,
        },
        alpha: 2.,
        bias: Some(vec![0., 1., 2.]),
    };
    let mut scratch = Vec::new();
    let mut out = [0.; 6];
    linear(&[1., -2., 3., 0., 1., -0.5], &layer, &mut scratch, &mut out);
    assert_eq!(out, [-5., 9., 2., 1., -1., 1.5]);
    layer.bias = None;
    layer.w.n = 2;
    layer.w.data = [&layer.w.data[6..], &layer.w.data[..3]].concat().into();
    linear(&[0., 1., -0.5], &layer, &mut scratch, &mut out[..2]);
    assert_eq!(out[..2], [-0.5, 1.]);
    assert_eq!(scratch, [0, 2, -1]);
}

#[test]
fn float_matrix_products_and_activations() {
    let a = [[1., 2., 3.], [-1., 1., 0.]];
    let bt = [[1., 0., -2.], [2., 1., 1.]];
    let product = a.map(|row| bt.map(|col| dot(&row, &col)));
    assert_eq!(product, [[-5., 7.], [-1., -1.]]);
    let b = [[1., 2.], [0., 1.], [-2., 1.]];
    for (row, expected) in a.iter().zip(product) {
        let mut out = [0.; 2];
        for (&scale, x) in row.iter().zip(&b) {
            axpy(scale, x, &mut out);
        }
        assert_eq!(out, expected);
    }

    let mut x = [-1., 0., 1., 2.];
    relu(&mut x);
    assert_eq!(x, [0., 0., 1., 2.]);
    let mut x = [-1000., -1., 0., 1., 1000.];
    sigmoid(&mut x);
    close("sigmoid", &x, &[0., 0.26894143, 0.5, 0.7310586, 1.]);
    let mut x = [1000., 1000., f32::NEG_INFINITY];
    softmax(&mut x);
    close("masked softmax", &x, &[0.5, 0.5, 0.]);
}

#[test]
fn scalar_softmax_matches_native_rounding() {
    // Width 30, zh-en Desktop, FLORES-200 devtest line 572. The first
    // exponent differs by one ULP between system libm implementations.
    for (argument, expected) in [
        (0xc1c4_1b17, 0x2dc6_c2ba),
        (0xbf65_b148, 0x3ed0_bd61),
        (0xc038_2489, 0x3d66_90d7),
        (0xbff7_cdfc, 0x3e13_bf1c),
        (0xc2b4_0000, 0x0008_ec28),
        (0xc2cf_cccd, 1),
        (0xc2d0_0000, 0),
    ] {
        assert_eq!(softmax_exp(f32::from_bits(argument)).to_bits(), expected);
    }
    let mut masked = [0., f32::from_bits(0xc1c4_1b17), f32::NEG_INFINITY];
    softmax(&mut masked);
    assert_eq!(masked, [1., f32::from_bits(0x2dc6_c2ba), 0.]);
}

#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
#[test]
#[ignore = "exhaustive comparison with macOS ARM64 expf, run in release mode"]
fn scalar_softmax_exp_matches_macos_arm64() {
    // Outside this interval the result rounds to 1 or 0.
    for bits in 2.0f32.powi(-26).to_bits()..=104f32.to_bits() {
        let x = -f32::from_bits(bits);
        assert_eq!(softmax_exp(x).to_bits(), x.exp().to_bits(), "x={x}");
    }
}

#[test]
fn position_tables_match_marian_arm64() {
    // One fingerprint per complete table from sinusoidalPositionEmbeddings(0).
    // A one-ULP change can cross a quantization boundary later in the encoder.
    for (dim, prefix, full) in [
        (256, 0xba5f_52c7_f249_40fe, 0x136c_459c_eab5_ce15),
        (384, 0xb86e_f856_469b_9982, 0xba4e_a709_2132_691b),
        (512, 0xd383_2e57_61ff_fb31, 0x040a_7093_e612_d373),
    ] {
        let mut table = vec![0.; 480 * dim];
        positions(dim, &mut table);
        for (rows, expected) in [(384, prefix), (480, full)] {
            let hash = table[..rows * dim]
                .iter()
                .fold(0xcbf2_9ce4_8422_2325u64, |hash, x| {
                    (hash ^ u64::from(x.to_bits())).wrapping_mul(0x0100_0000_01b3)
                });
            assert_eq!(hash, expected, "dimension {dim} rows {rows}");
        }
    }
}

#[test]
fn positions_embedding_and_first_step() {
    let w = Matrix {
        k: 2,
        n: 4,
        data: vec![0, 0, 0, 0, -2, 2, -4, 4].into(),
        scale: 4.,
    };
    let mut pos = [0.; 8];
    positions(4, &mut pos);
    close(
        "positions",
        &pos,
        &[0., 0., 1., 1., 1f32.sin(), 0.0001, 1f32.cos(), 1.],
    );
    let mut out = [0.; 4];
    embed(None, &w, &pos[..4], &mut out);
    assert_eq!(out, [0., 0., 1., 1.]);
    embed(Some(1), &w, &pos[..4], &mut out);
    assert_eq!(out, [-1., 1., -1., 3.]);
}

#[test]
fn normalization_matches_arm64_reference_bits() {
    // Captured with RTen 0.28.0 before replacing the final affine transform.
    for (dim, expected) in [
        (256, 0x9bfc_9cad_64d0_a0c8),
        (384, 0xda1e_3f83_edbe_0e86),
        (512, 0x7406_11c4_49e1_ba75),
    ] {
        let norm = Norm {
            gamma: (0..dim).map(|i| (i % 31) as f32 / 17. - 1.).collect(),
            beta: (0..dim).map(|i| (i % 13) as f32 / 7. - 1.).collect(),
        };
        let mut x: Vec<_> = (0..dim).map(|i| (i * 37 % 127) as f32 / 32. - 2.).collect();
        let residual: Vec<_> = (0..dim).map(|i| (i * 19 % 47) as f32 / 16. - 1.).collect();
        residual_norm(&mut x, &residual, &norm);
        let hash = x.iter().fold(0xcbf2_9ce4_8422_2325u64, |hash, v| {
            (hash ^ u64::from(v.to_bits())).wrapping_mul(0x0100_0000_01b3)
        });
        assert_eq!(hash, expected, "dimension {dim}");
    }

    let norm = Norm {
        gamma: Box::new([-1.; 16]),
        beta: Box::new([-0.; 16]),
    };
    let mut x = [0.; 16];
    residual_norm(&mut x, &[0.; 16], &norm);
    assert!(x.iter().all(|v| v.to_bits() == 0));
}

#[test]
fn normalization_with_residual_constant_and_variable_rows() {
    let norm = Norm {
        gamma: Box::new([2.; 16]),
        beta: Box::new([3.; 16]),
    };
    let mut x = [1.; 32];
    let mut r = [0.; 32];
    r[24..].fill(2.);
    residual_norm(&mut x, &r, &norm);
    close("constant norm", &x[..16], &[3.; 16]);
    close("negative norm", &x[16..24], &[1.; 8]);
    close("positive norm", &x[24..], &[5.; 8]);
}

#[test]
#[ignore = "requires the fixed es-en model and the native trace driver"]
fn real_operator_trace() {
    use serde_json::Value;
    use std::{
        collections::HashMap,
        io::Write,
        path::Path,
        process::{Command, Stdio},
    };

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../references");
    let path = root.join("models/es-en");
    let mut child = Command::new(root.join("translations/inference/build/native-driver"))
        .arg(path.join("config.yaml"))
        .args(["--trace", "-", "--layer", "1", "--step", "0"])
        .env("VECLIB_MAXIMUM_THREADS", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(child.stdin.take().unwrap(), r#"["Hola, mundo."]"#).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let response: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(response["output"][0], "Hi, world.");
    let mut trace = HashMap::new();
    for line in std::str::from_utf8(&output.stderr).unwrap().lines() {
        let record: Value = serde_json::from_str(line).unwrap();
        if let Some(name) = record["name"].as_str() {
            let data: Vec<f32> = serde_json::from_value(record["data"].clone()).unwrap();
            trace.insert(name.to_owned(), data);
        }
    }

    let model = crate::Model::from_dir(path).unwrap();
    let net = &model.0.net;
    let att = &net.encoder[0].att;
    let d = model.info().dimension;
    let src = &trace["encoder_emb"];
    let mut pos = vec![0.; src.len()];
    positions(d, &mut pos);
    let mut embedded = vec![0.; src.len()];
    for (i, id) in response["source"][0][0]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
    {
        let span = i * d..(i + 1) * d;
        embed(
            Some(id.as_u64().unwrap() as usize),
            &net.tgt,
            &pos[span.clone()],
            &mut embedded[span],
        );
    }
    close("encoder_emb", &embedded, src);

    let mut scratch = Vec::new();
    let mut q = vec![0.; src.len()];
    linear(src, &att.q, &mut scratch, &mut q);
    assert_eq!(scratch.len(), trace["encoder_l1_self_q_i8"].len());
    for (i, (&x, &r)) in scratch
        .iter()
        .zip(&trace["encoder_l1_self_q_i8"])
        .enumerate()
    {
        assert_eq!(x as f32, r, "INT8 index {i}");
    }
    let mut accum = Vec::new();
    for row in scratch.chunks_exact(d) {
        for col in att.q.w.data.chunks_exact(d) {
            accum.push(dot_i8(row, col));
        }
    }
    assert_eq!(accum.len(), trace["encoder_l1_self_q_i32"].len());
    for (i, (&x, &r)) in accum
        .iter()
        .zip(&trace["encoder_l1_self_q_i32"])
        .enumerate()
    {
        assert_eq!(x, r as i32, "INT32 index {i}");
    }
    println!(
        "INT8 {:?} INT32 {:?} ({} exact)",
        &scratch[..3],
        &accum[..3],
        accum.len()
    );
    close("encoder_l1_self_q", &q, &trace["encoder_l1_self_q"]);
    let mut residual = trace["encoder_l1_self_o"].clone();
    residual_norm(&mut residual, src, &att.norm);
    close("encoder_l1_self", &residual, &trace["encoder_l1_self"]);
}
