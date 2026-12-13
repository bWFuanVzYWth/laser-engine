mod fixture;
use fixture::{Case, Kernel, Result};
use openpbr::{Material, Medium};

#[test]
#[ignore = "requires Vulkan compute: bidirectional BSDF and shared-hero density"]
fn bidirectional_density_and_hero_collapse() -> Result {
    fn close(actual: f32, expected: f32) {
        assert!(
            actual.is_finite() && (actual - expected).abs() <= 3e-5 * expected.abs().max(1.),
            "{actual} != {expected}"
        );
    }

    let case = |view, u, eta| Case {
        material: Material::dielectric(0., None).unwrap(),
        view,
        u,
        incident: Medium::VACUUM,
        transmitted: Medium::new(eta, [0.; 3]).unwrap(),
    };
    let cases = [
        case([0., 0., 1., 1.], [0.; 4], 1.5),
        case([0., 0., 1., 0.], [0.; 4], 1.5),
        case([0., 0., 1., 0.2], [0., 0., 0.1, 1.], 1.5),
        case([0.6, 0., 0.8, 0.2], [0.2, 0.3, 0.99, 1.], 1.5),
        case([0.6, 0., -0.8, 0.2], [0.2, 0.3, 0.1, 1.], 1.5),
        case([0., 0., 1., 1.], [0., 0., 0.1, 2.], 1.5),
        case([0., 0., 1., 0.], [0., 0., 0.99, 2.], 1.5),
        case([0.8, 0., -0.6, 0.], [0., 0., 0.1, 2.], 1.5),
        case([0., 0., 1., 1.], [0., 0., 0.1, 2.], 1.),
        case([0.6, 0., 0.8, 0.4], [0., 0.8, 0.6, 3.], 1.),
        case([0.6, 0., 0.8, 0.4], [0., 0.8, 0.6, 3.], 1.5),
        case([0.6, 0., 0.8, 0.], [0., 0.8, 0.6, 3.], 1.5),
    ];
    let variants: [(usize, &[u8]); 2] = [
        (
            4,
            include_bytes!(concat!(env!("OUT_DIR"), "/bidirectional.spv")),
        ),
        (
            6,
            include_bytes!(concat!(env!("OUT_DIR"), "/bidirectional-hwss6.spv")),
        ),
    ];
    for (lanes, shader) in variants {
        let rows = Kernel::from_shader(&cases, false, shader)?.run()?;
        for (row, hero_supported) in rows[..2].iter().zip([true, false]) {
            let first = usize::from(!hero_supported);
            let forward = (first..lanes).map(|i| i + 1).sum::<usize>() as f32 / lanes as f32;
            let joint =
                (first..lanes).map(|i| (i + 1) * (lanes - i)).sum::<usize>() as f32 / lanes as f32;
            close(row[0][0], forward);
            close(row[0][1], (lanes + 1) as f32 / 2.);
            close(row[0][2], joint);
            close(row[3][0] - row[3][2], 0.5 / 60.);
            close(row[3][1], 1.5);
            close(row[3][3], 1.5);
            if hero_supported {
                close(row[0][3], 1. / lanes as f32);
                close(row[1][0], 1. / (lanes as f32 * forward));
                assert_eq!(row[1][1], 1.);
                close(row[1][2], forward);
                assert_eq!(row[1][3], 0.);
                assert_eq!(&row[4][1..3], &[1., 0.]);
                close(row[4][0], 1.);
                close(row[4][3], forward);
            } else {
                assert_eq!(row[0][3], 0.);
                assert_eq!(&row[1][..2], &[0., 0.]);
                assert_eq!(row[4][0], 0.);
                close(row[4][3], 1.);
            }
        }

        for ((row, event), cos_i) in rows[2..5].iter().zip([8, 4, 8]).zip([1., 0.8, 0.8]) {
            assert_eq!(row[2][0].to_bits(), event, "{row:?}");
            assert_eq!(row[2][1].to_bits(), event);
            let [sample_pdf, importance_pdf, evaluated_pdf, reverse_pdf] = row[1];
            let [radiance, importance, evaluated, reverse_importance] = row[3];
            let eta = row[0][3];
            assert!(sample_pdf > 0. && reverse_pdf > 0.);
            close(sample_pdf, importance_pdf);
            close(sample_pdf, evaluated_pdf);
            close(radiance, evaluated);
            close(radiance * eta * eta, importance);
            close(radiance / row[0][2].abs(), reverse_importance / cos_i);
        }
        close(rows[2][1][3], rows[2][1][0] / 1.5_f32.powi(2));

        for (row, (event, reflect_mass)) in
            rows[5..9]
                .iter()
                .zip([(32, 0.2), (16, 0.04), (16, 1.), (32, 0.)])
        {
            assert_eq!(row[2][0].to_bits(), event);
            assert_eq!(row[2][1].to_bits(), event);
            for offset in [0, 2] {
                close(row[1][offset], reflect_mass);
                close(row[1][offset + 1], 1. - reflect_mass);
            }
            close(
                row[3][0],
                if event == 16 {
                    reflect_mass
                } else {
                    1. - reflect_mass
                },
            );
            close(row[3][0], row[3][1]);
            close(row[3][2] * row[0][3].powi(2), row[3][3]);
        }

        for row in &rows[9..] {
            close(row[0][1], row[0][2]);
            close(row[1][0], 0.6 / 4.);
            assert_eq!(row[1][1], 0.);
            close(row[1][2], 1.5625);
            assert_eq!(row[1][3], 1.);
        }
        assert!((rows[10][0][0] - rows[10][0][1]).abs() > 0.01);
        assert_eq!(rows[11][3][3], 16.);
        close(rows[11][3][0], rows[11][3][1]);
    }
    Ok(())
}

#[test]
#[ignore = "requires Vulkan compute: delta branch frequencies and independent weighted-energy oracle"]
fn delta_sqrt_and_primary_proposals_preserve_energy() -> Result {
    const N: usize = 16384;
    let mut cases = Vec::new();
    let mut expected = Vec::new();
    for eta in [1_f64, 1.000001, 1.333, 1.5, 2.5] {
        for kind in 0..4 {
            let thin = kind == 1 || kind == 3;
            let f = ((eta - 1.) / (eta + 1.)).powi(2);
            let (r, t) = if thin {
                let t = (1. - f) / (1. + f);
                ([f * (1. + t); 3], [t; 3])
            } else {
                ([f; 3], [(1. - f) / (eta * eta); 3])
            };
            // 18/19 为首面固体与薄片入口。IOR 匹配时只有透射。
            let probability = if kind >= 2 && f > 0. {
                0.5
            } else if thin {
                (r[0] / (r[0] + t[0])).sqrt()
            } else {
                f.sqrt()
            };
            expected.push((probability, r, t));
            for i in 0..N {
                cases.push(Case {
                    material: Material::dielectric(0., thin.then_some(1.))?,
                    view: [0., 0., 1., 0.],
                    u: [
                        0.5,
                        0.5,
                        (i as f32 + 0.5) / N as f32,
                        if kind >= 2 {
                            if thin { 19. } else { 18. }
                        } else {
                            0.
                        },
                    ],
                    incident: Medium::VACUUM,
                    transmitted: Medium::new(eta as f32, [0.; 3])?,
                });
            }
        }
    }
    // 吸收薄片的反射与透射均是带颜色的完整多次内反射级数，概率先归一化再开方。
    let f = 0.04_f64;
    let a = [0.2_f64, 0.7, 2.].map(|sigma| (-sigma).exp());
    let t = a.map(|a| (1. - f).powi(2) * a / (1. - (f * a).powi(2)));
    let r = std::array::from_fn(|i| f * (1. + t[i] * a[i]));
    let rmean = r.iter().sum::<f64>() / 3.;
    let tmean = t.iter().sum::<f64>() / 3.;
    expected.push(((rmean / (rmean + tmean)).sqrt(), r, t));
    for i in 0..N {
        cases.push(Case {
            material: Material::dielectric(0., Some(1.))?,
            view: [0., 0., 1., 0.],
            u: [0.5, 0.5, (i as f32 + 0.5) / N as f32, 0.],
            incident: Medium::VACUUM,
            transmitted: Medium::new(1.5, [0.2, 0.7, 2.])?,
        });
    }
    let rows = Kernel::new(&cases, false)?.run()?;
    for (group, ((probability, r, t), rows)) in
        expected.iter().zip(rows.chunks_exact(N)).enumerate()
    {
        let mut count = 0;
        let mut reflected = [0_f64; 3];
        let mut transmitted = [0_f64; 3];
        for row in rows {
            let flags = row[2][0].to_bits();
            assert!(
                flags == 17 || flags == 18,
                "group={group} rejected delta sample {flags}"
            );
            let reflect = flags == 17;
            count += usize::from(reflect);
            let p = f64::from(row[1][3]);
            let target = if reflect {
                *probability
            } else {
                1. - probability
            };
            assert!(
                p > 0. && (p - target).abs() < 2e-6,
                "group={group} pdf={p} expected={target}"
            );
            let accumulator = if reflect {
                &mut reflected
            } else {
                &mut transmitted
            };
            for c in 0..3 {
                accumulator[c] += f64::from(row[1][c]) / p / N as f64;
            }
        }
        assert!(
            (count as f64 / N as f64 - probability).abs() < 2. / N as f64,
            "group={group} count={count} q={probability}"
        );
        for c in 0..3 {
            assert!(
                (reflected[c] - r[c]).abs() < 8. / N as f64,
                "group={group} R {reflected:?} vs {r:?}"
            );
            assert!(
                (transmitted[c] - t[c]).abs() < 8. / N as f64,
                "group={group} T {transmitted:?} vs {t:?}"
            );
        }
        eprintln!(
            "delta group={group} reflection={:.6} expected={probability:.6} R={reflected:?} T={transmitted:?}",
            count as f64 / N as f64
        );
    }
    Ok(())
}

#[test]
#[ignore = "requires Vulkan compute: zero lobes and near-TIR probability precision"]
fn delta_probability_endpoints_do_not_lose_small_transmission() -> Result {
    let inputs = [
        (0., 0.),
        (0., 1.),
        (1., 0.),
        (0.02, 0.98),
        (0.04, 0.96),
        (f32::from_bits(1f32.to_bits() - 1), 1e-12),
        (1., 1e-12),
        (1e-20, 1.),
    ];
    let cases = inputs.map(|(r, t)| Case {
        material: Material::dielectric(0., None).unwrap(),
        view: [r, t, 0., 0.],
        u: [0., 0., 0., 17.],
        incident: Medium::VACUUM,
        transmitted: Medium::VACUUM,
    });
    for ((r, t), row) in inputs.into_iter().zip(Kernel::new(&cases, false)?.run()?) {
        let [pr, pt, reflected, transmitted] = row[0];
        let [split_r, split_t, physical_r, physical_t] = row[1];
        let root = r.sqrt();
        let complement = (1. - r) / (1. + root);
        assert!((reflected - root).abs() <= 2e-7 * root);
        assert!((transmitted - complement).abs() <= 2e-7 * complement);
        assert_eq!([physical_r, physical_t], [r, 1. - r]);
        let split = if r > 0. && r < 1. {
            [0.5; 2]
        } else {
            [r, 1. - r]
        };
        assert_eq!([split_r, split_t], split);
        assert!(pr.is_finite() && pt.is_finite());
        if r + t == 0. {
            assert_eq!([pr, pt], [0., 0.]);
            continue;
        }
        assert!((pr + pt - 1.).abs() < 2e-7);
        if t > 0. {
            assert!(pt > 0., "positive transmission disappeared at ({r},{t})");
        }
        if r == 0. {
            assert_eq!([pr, pt], [0., 1.]);
        }
        if t == 0. {
            assert_eq!([pr, pt], [1., 0.]);
        }
    }
    Ok(())
}

#[test]
#[ignore = "requires Vulkan: six-lane HWSS versus independent monochromatic closures"]
fn hwss_six_lanes_match_monochromatic_response_pdf_and_hero_mapping() -> Result {
    let mut cases = Vec::new();
    for base in [[0.; 3], [0.3, 0.6, 0.8]] {
        for roughness in [0., 0.003, 0.01, 0.4, 1.] {
            for metal in [0., 0.3, 1.] {
                for sss in [0., 0.4, 1.] {
                    for ior in [1., 1.5, 2.5] {
                        for view in [[0., 0., 1., 0.], [0.8, 0., 0.6, 0.]] {
                            for u in [[0., 0., 0.], [0.1, 0.3, 0.1], [0.3, 0.8, 0.9]] {
                                for mode in [14., 15., 16.] {
                                    cases.push(Case {
                                        material: Material::opaque(
                                            base, roughness, ior, metal, sss,
                                        )?,
                                        view,
                                        u: [u[0], u[1], u[2], mode],
                                        incident: Medium::VACUUM,
                                        transmitted: Medium::VACUUM,
                                    });
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    let first_group = cases.clone();
    cases.extend(first_group.into_iter().map(|mut case| {
        case.view[3] = 3.;
        case
    }));
    let shader = include_bytes!(concat!(env!("OUT_DIR"), "/production-hwss6.spv"));
    for (i, (case, row)) in cases
        .iter()
        .zip(Kernel::from_shader(&cases, false, shader)?.run()?)
        .enumerate()
    {
        assert_eq!(row[2][3].to_bits() >> 16, 84, "HWSS state ABI");
        let words = case.material.to_words();
        let expected = u32::from(f32::from_bits(words[5]) < 1. && f32::from_bits(words[4]) != 1.);
        assert_eq!(
            row[2][3].to_bits() & 65535,
            expected,
            "case={i}: LUT queries"
        );
        if case.u[3] != 14. {
            // 多波长响应的diffuse/glossy并集可以不同；传播半球和离散测度必须与hero一致。
            let measure = |flags: u32| {
                u32::from(flags & (1 | 4 | 16) != 0)
                    | (u32::from(flags & (2 | 8 | 32) != 0) << 1)
                    | (u32::from(flags & (16 | 32) != 0) << 2)
            };
            assert_eq!(
                measure(row[2][0].to_bits()),
                measure(row[2][1].to_bits()),
                "case={i}: hero measure"
            );
            if row[2][0].to_bits() == 0 {
                continue;
            }
        }
        for (a, b) in [(row[0], row[1]), (row[3], row[4])] {
            for c in 0..4 {
                assert!(
                    a[c].is_finite()
                        && b[c].is_finite()
                        && (a[c] - b[c]).abs() <= 5e-5 * b[c].abs().max(1.),
                    "case={i} lane={c} {:?}: {} != {}",
                    case,
                    a[c],
                    b[c]
                );
            }
        }
    }
    Ok(())
}

#[test]
#[ignore = "requires Vulkan compute: compact states, independent oracle and per-case LUT reads"]
fn mers_compact_state_preserves_observables_and_reads_energy_once() -> Result {
    let mut cases = Vec::new();
    for base in [[0.; 3], [0.3, 0.6, 0.8], [0.5, 0.25, 0.125], [1., 0.2, 0.]] {
        for roughness in [0., 1. / 255., 2. / 255., 3. / 255., 0.4, 1.] {
            for metal in [0., 0.3, 1.] {
                for sss in [0., 0.4, 1.] {
                    for ior in [1., f32::from_bits(1_f32.to_bits() + 1), 1.0001, 1.5, 2.5] {
                        // CPU 独立重建 MERS 的薄层反照率；GPU 紧凑入口只接收底色。
                        let peak = base.into_iter().fold(0.0_f32, f32::max);
                        let scale = if sss > 0. {
                            1.5 / (1.5 * peak).max(1.)
                        } else {
                            1.
                        };
                        let albedo = base.map(|v| (v * scale).clamp(0., 1.));
                        let material = Material::opaque(base, roughness, ior, metal, sss)?
                            .with_subsurface_color(albedo)?;
                        for view in [
                            [0., 0., 1., 0.],
                            [0.8, 0., 0.6, 0.],
                            [0.999, 0., 0.04471018, 0.],
                        ] {
                            for u in [
                                [0., 0., 0.],
                                [0.1, 0.3, 0.1],
                                [0.3, 0.8, 0.9],
                                [0.99999, 0.999, 0.5],
                            ] {
                                for mode in [9., 10., 11.] {
                                    cases.push(Case {
                                        material,
                                        view,
                                        u: [u[0], u[1], u[2], mode],
                                        incident: Medium::VACUUM,
                                        transmitted: Medium::VACUUM,
                                    });
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    let rows = Kernel::new(&cases, false)?.run()?;
    for (i, row) in rows.iter().enumerate() {
        assert_eq!(row[2][0].to_bits(), row[2][1].to_bits(), "case={i}: flags");
        assert_eq!(row[2][3].to_bits() >> 16, 68, "compact state ABI");
        let words = cases[i].material.to_words();
        let ior = f32::from_bits(words[4]);
        let metal = f32::from_bits(words[5]);
        let expected = if metal == 1. || ior == 1. { 0 } else { 1 };
        assert_eq!(row[2][3].to_bits() & 65535, expected, "case={i}: LUT reads");
        for (a, b) in [(row[0], row[1]), (row[3], row[4])] {
            for c in 0..4 {
                assert!(
                    a[c].is_finite()
                        && b[c].is_finite()
                        && (a[c] - b[c]).abs() <= 3e-5 * b[c].abs().max(1.),
                    "case={i} channel={c}: {} != {}",
                    a[c],
                    b[c]
                );
            }
        }
    }
    Ok(())
}

#[test]
#[ignore = "requires Vulkan compute: MERS cosine mapping and analytic marginal PDF"]
fn mers_diffuse_uses_cosine_mapping_and_analytic_marginal_pdf() -> Result {
    let base = [0.5, 0.25, 0.125];
    let mut cases = Vec::new();
    for sss in [0., 0.4, 1.] {
        let material = Material::opaque(base, 0.4, 1., 0., sss)?
            .with_subsurface_color(base.map(|v| v * 1.5))?;
        for view in [[0., 0., 1., 0.], [0.8, 0., 0.6, 0.]] {
            for x in [0., 0.2, 0.8, 0.9999] {
                for y in [0., 0.3, 0.7] {
                    for z in [0., 0.1, 0.4, 0.9, 1.] {
                        cases.push(Case {
                            material,
                            view,
                            u: [x, y, z, 9.],
                            incident: Medium::VACUUM,
                            transmitted: Medium::VACUUM,
                        });
                    }
                }
            }
        }
    }
    for (i, (case, row)) in cases
        .iter()
        .zip(Kernel::new(&cases, false)?.run()?)
        .enumerate()
    {
        let sss = f32::from_bits(case.material.to_words()[6]);
        let probability = (sss * 1.5) / ((1. - sss) + sss * 1.5);
        let transmission =
            probability > 0. && case.u[2] <= probability && case.u[2] / probability <= 0.333_333_3;
        let radius = case.u[0].sqrt();
        let phi = std::f32::consts::TAU * case.u[1];
        let cosine = (1. - case.u[0]).sqrt();
        let direction = [
            radius * phi.cos(),
            radius * phi.sin(),
            if transmission { -cosine } else { cosine },
        ];
        for (c, expected) in direction.into_iter().enumerate() {
            assert!((row[0][c] - expected).abs() < 3e-5, "case={i}: direction");
        }
        let side = if transmission { 1. / 3. } else { 2. / 3. };
        let density = cosine / std::f32::consts::PI;
        let expected_pdf = density
            * if transmission {
                probability * side
            } else {
                1. - probability + probability * side
            };
        assert!((row[3][3] - expected_pdf).abs() < 3e-5, "case={i}: PDF");
        for (c, color) in base.into_iter().enumerate() {
            let expected = density
                * (if transmission { 0. } else { color * (1. - sss) } + color * 1.5 * sss * side);
            assert!((row[3][c] - expected).abs() < 3e-5, "case={i}: response");
        }
    }
    Ok(())
}

#[test]
#[ignore = "requires Vulkan compute: resource-proven flows versus the original sampler"]
fn resource_proven_flows_preserve_random_mapping_response_and_pdf() -> Result {
    let mut cases = Vec::new();
    for roughness in [0., 1. / 255., 2. / 255., 3. / 255., 0.4, 1.] {
        for metal in [0., 0.3, 1.] {
            for sss in [0., 0.4, 1.] {
                for ior in [1., 1.5] {
                    let material = Material::opaque([0.3, 0.6, 0.8], roughness, ior, metal, sss)?;
                    for view in [[0., 0., 1., 0.], [0.8, 0., 0.6, 0.]] {
                        for u in [
                            [0., 0., 0., 8.],
                            [0.1, 0.3, 0.1, 8.],
                            [0.3, 0.8, 0.9, 8.],
                            [0.99999, 0.999, 0.5, 8.],
                        ] {
                            cases.push(Case {
                                material,
                                view,
                                u,
                                incident: Medium::VACUUM,
                                transmitted: Medium::VACUUM,
                            });
                        }
                    }
                }
            }
        }
    }
    let rows = Kernel::new(&cases, false)?.run()?;
    for (i, row) in rows.iter().enumerate() {
        assert_eq!(
            row[2][0].to_bits(),
            row[2][1].to_bits(),
            "case={i}: {:?} rows={row:?}",
            cases[i]
        );
        for (a, b) in [(row[0], row[1]), (row[3], row[4])] {
            for c in 0..4 {
                assert!(
                    a[c].is_finite()
                        && b[c].is_finite()
                        && (a[c] - b[c]).abs() <= 3e-5 * b[c].abs().max(1.),
                    "case={i} channel={c}: {} != {}",
                    a[c],
                    b[c]
                );
            }
        }
    }
    Ok(())
}

#[test]
#[ignore = "requires Vulkan compute: joint evaluation versus independent response/PDF oracle"]
fn joint_opaque_evaluation_preserves_response_pdf_and_flags() -> Result {
    let mut cases = Vec::new();
    for base in [[0.; 3], [0.3, 0.6, 0.8]] {
        for roughness in [0., 0.03, 0.4, 1.] {
            for metal in [0., 0.3, 1.] {
                for sss in [0., 0.4, 1.] {
                    for ior in [1., 1.5] {
                        let material = Material::opaque(base, roughness, ior, metal, sss)?;
                        for view in [[0., 0., 1., 0.], [0.8, 0., 0.6, 0.]] {
                            for direction in [
                                [0., 0., 1.],
                                [0.6, 0., 0.8],
                                [-0.8, 0., 0.6],
                                [0., 0.8, -0.6],
                                [1., 0., 0.],
                            ] {
                                cases.push(Case {
                                    material,
                                    view,
                                    u: [direction[0], direction[1], direction[2], 7.],
                                    incident: Medium::VACUUM,
                                    transmitted: Medium::VACUUM,
                                });
                            }
                        }
                    }
                }
            }
        }
    }
    let rows = Kernel::new(&cases, false)?.run()?;
    for (index, row) in rows.iter().enumerate() {
        assert_eq!(
            row[2][0].to_bits(),
            row[2][1].to_bits(),
            "case={index}: flags"
        );
        for channel in 0..4 {
            let a = row[3][channel];
            let b = row[4][channel];
            assert!(
                a.is_finite() && b.is_finite() && (a - b).abs() <= 3e-5 * b.abs().max(1.),
                "case={index} channel={channel}: {a} != {b}"
            );
        }
    }
    Ok(())
}

// 系数先过滤再用 nm 多项式求值，会放大硬件过滤权重的定点误差。
// 以每轴 1/256 texel 的包络和 f32 运算舍入界验证，不能要求 GPU 等于全精度 CPU 插值。
fn reflectance_filter_bounds(rgb: [f32; 3], nm: f32, texture: &[[f32; 4]]) -> [f64; 2] {
    if rgb[0] == rgb[1] && rgb[1] == rgb[2] {
        return [f64::from(rgb[0]) - 1e-6, f64::from(rgb[0]) + 1e-6];
    }
    let [r, g, b] = rgb;
    let group = if r > g {
        if r > b { 0 } else { 2 }
    } else if g > b {
        1
    } else {
        2
    };
    let z = f64::from(rgb[group]).max(1e-6);
    let inverse = |v: f64| 0.5 - ((1. - 2. * v).clamp(-1., 1.).asin() / 3.).sin();
    let p = [
        f64::from(rgb[(group + 1) % 3]) / z,
        f64::from(rgb[(group + 2) % 3]) / z,
        inverse(inverse(z)),
    ]
    .map(|v| v * 63.);
    let left = p.map(|v| (v as usize).min(62));
    let weight = std::array::from_fn::<_, 3, _>(|i| p[i] - left[i] as f64);
    let mut bounds = [f64::INFINITY, f64::NEG_INFINITY];
    let nm = f64::from(nm);
    for corner in 0..8 {
        let w = std::array::from_fn::<_, 3, _>(|i| {
            (weight[i]
                + if (corner >> i) & 1 == 0 {
                    -1. / 256.
                } else {
                    1. / 256.
                })
            .clamp(0., 1.)
        });
        let mut coefficients = [0.; 3];
        for dz in 0..2 {
            for dy in 0..2 {
                for dx in 0..2 {
                    let k = [dx, dy, dz]
                        .iter()
                        .enumerate()
                        .map(|(i, d)| if *d == 0 { 1. - w[i] } else { w[i] })
                        .product::<f64>();
                    let texel = texture
                        [((left[2] + dz) * 64 + left[1] + dy) * 192 + group * 64 + left[0] + dx];
                    for c in 0..3 {
                        coefficients[c] += k * f64::from(texel[c]);
                    }
                }
            }
        }
        let [a, b, c] = coefficients;
        let value = (a * nm + b) * nm + c;
        let rounding =
            32. * f64::from(f32::EPSILON) * (a.abs() * nm * nm + b.abs() * nm + c.abs() + 1.);
        bounds[0] = bounds[0].min(value - rounding);
        bounds[1] = bounds[1].max(value + rounding);
    }
    bounds.map(|x| 0.5 * x / (x * x + 1.).sqrt() + 0.5)
}

#[test]
#[ignore = "requires Vulkan compute and float32 texture filtering"]
fn spectral_lut_coordinates_match_double_inverse_smoothstep() -> Result {
    let mut cases = Vec::new();
    for i in 0..=4096 {
        let u = i as f32 / 4096.;
        let edge = 0.5 * (1. - u).powi(4);
        for value in [u, edge, 1. - edge] {
            cases.push(Case {
                material: Material::dielectric(0., None)?,
                view: [value.max(1e-6), 0., 0., 0.],
                u: [0., 0., 0., 20.],
                incident: Medium::VACUUM,
                transmitted: Medium::VACUUM,
            });
        }
    }
    let inverse = |v: f64| 0.5 - ((1. - 2. * v).asin() / 3.).sin();
    for (case, row) in cases.iter().zip(Kernel::spectral(&cases)?.run()?) {
        let y = f64::from(case.view[0]);
        let expected = inverse(inverse(y)) * 63.;
        let actual = f64::from(row[0][2]) * 64. - 0.5;
        assert!(
            (actual - expected).abs() < 3e-5,
            "z({y}) = {actual}, expected {expected}"
        );
    }
    Ok(())
}

#[test]
#[ignore = "requires Vulkan compute and float32 texture filtering"]
fn spectral_hardware_lookup_matches_cpu_and_preserves_material_units() -> Result {
    use color::rgb_spectrum::{self, Wavelengths};
    let wavelengths = Wavelengths::new([420., 550., 720.])?;
    let mut cases = Vec::new();
    for rgb in [
        [0.; 3],
        [1.; 3],
        [0.18; 3],
        [0.7, 0.1, 0.02],
        [0.02, 0.65, 0.1],
        [0.01, 0.05, 0.8],
        [0.2, 0.4, 0.7],
        [1., 0.9, 0.2],
        [0.3, 0.3, 0.1],
        [0.3, 0.1, 0.3],
        [0.1, 0.3, 0.3],
    ] {
        cases.push(Case {
            material: Material::opaque(rgb, 0.4, 1.5, 0.2, 0.3)?
                .with_subsurface_color([0.15, 0.5, 0.8])?,
            view: [0., 0., 1., 0.],
            u: [0.23, 0.47, 0.61, 6.],
            incident: Medium::VACUUM,
            transmitted: Medium::new(1.5, [0.2, 0.4, 0.6])?,
        });
    }
    let actual = Kernel::spectral(&cases)?.run()?;
    let sss = rgb_spectrum::reflectance([0.15, 0.5, 0.8])?.sample_packet(wavelengths);
    let sigma = rgb_spectrum::coefficient([0.2, 0.4, 0.6])?.sample_packet(wavelengths);
    let texture = rgb_spectrum::texture_texels();
    let mut maximum_error = 0.0f32;
    for (case, row) in cases.iter().zip(actual) {
        let words = case.material.to_words();
        let rgb = std::array::from_fn(|c| f32::from_bits(words[c]));
        let base = rgb_spectrum::reflectance(rgb)?.sample_packet(wavelengths);
        let emission = rgb_spectrum::emission(rgb.map(|v| v * 4.))?.sample_packet(wavelengths);
        for c in 0..3 {
            let nm = wavelengths.to_array()[c];
            let base_bounds = reflectance_filter_bounds(rgb, nm, &texture);
            let sss_bounds = reflectance_filter_bounds([0.15, 0.5, 0.8], nm, &texture);
            let sigma_bounds = reflectance_filter_bounds([0.2 / 1.2, 0.4 / 1.2, 0.5], nm, &texture)
                .map(|v| v * 1.2);
            let scale = 2. * rgb.iter().map(|v| v * 4.).fold(1e-4, f32::max);
            let emission_bounds =
                reflectance_filter_bounds(rgb.map(|v| v * 4. / scale), nm, &texture)
                    .map(|v| v * f64::from(scale) * f64::from(rgb_spectrum::d65_normalized(nm)));
            for (a, b, bounds) in [
                (row[0][c], base[c], base_bounds),
                (row[1][c], sss[c], sss_bounds),
                (row[3][c + 1], sigma[c], sigma_bounds),
                (row[4][c], emission[c], emission_bounds),
            ] {
                maximum_error = maximum_error.max((a - b).abs() / b.abs().max(1.));
                assert!(
                    a.is_finite() && f64::from(a) >= bounds[0] && f64::from(a) <= bounds[1],
                    "{rgb:?} lane={c}: GPU={a}, CPU={b}, hardware bounds={bounds:?}"
                );
            }
        }
        assert_eq!(row[0][3], 0.4);
        assert_eq!(row[3][0], 1.5);
    }
    eprintln!("spectral hardware lookup maximum normalized error: {maximum_error}");
    Ok(())
}

#[test]
#[ignore = "requires Vulkan compute and float32 texture filtering"]
fn spectral_bsdf_matches_independently_prepared_cpu_inputs() -> Result {
    use color::rgb_spectrum::Wavelengths;
    let wavelengths = Wavelengths::new([420., 550., 720.])?;
    let mut source = Vec::new();
    for material in [
        Material::opaque([0.3, 0.6, 0.8], 0.4, 1.5, 0., 0.)?,
        Material::opaque([0.7, 0.3, 0.1], 0.6, 1.5, 1., 0.)?,
        Material::opaque([0.2, 0.4, 0.6], 0.5, 1.5, 0.3, 0.4)?
            .with_subsurface_color([0.8, 0.2, 0.4])?,
        Material::dielectric(0.5, None)?,
        Material::dielectric(0.5, Some(0.25))?,
        Material::dielectric(0., None)?,
    ] {
        for u in [[0.23, 0.47, 0.11, 0.], [0.67, 0.31, 0.79, 0.]] {
            source.push(Case {
                material,
                view: [0.6, 0., 0.8, 0.],
                u,
                incident: Medium::VACUUM,
                transmitted: Medium::new(1.5, [0.2, 0.4, 0.6])?,
            });
        }
    }
    let prepared = source
        .iter()
        .map(|c| {
            Ok(Case {
                material: openpbr::spectral::Material::from_rec2020(c.material, wavelengths)
                    .sampled(),
                incident: openpbr::spectral::Medium::from_rec2020(c.incident, wavelengths)?
                    .sampled(),
                transmitted: openpbr::spectral::Medium::from_rec2020(c.transmitted, wavelengths)?
                    .sampled(),
                ..c.clone()
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let expected = Kernel::new(&prepared, false)?.run()?;
    let actual = Kernel::spectral(&source)?.run()?;
    for (index, (a, b)) in actual.iter().zip(&expected).enumerate() {
        assert_eq!(
            a[2].map(f32::to_bits),
            b[2].map(f32::to_bits),
            "case {index}: events"
        );
        for row in [0, 1, 3, 4] {
            for c in 0..4 {
                assert!(
                    (a[row][c] - b[row][c]).abs() < 0.003 * b[row][c].abs().max(1.),
                    "case={index}, row={row}, lane={c}: {} != {}",
                    a[row][c],
                    b[row][c]
                );
            }
        }
    }
    Ok(())
}
const MEDIA_AND_VIEWS: [(f32, f32, f32); 3] = [(1.0, 1.5, 1.0), (1.0, 1.5, 0.2), (1.5, 1.0, 0.3)];

fn stratified_cases(
    material: Material,
    (ior_a, ior_b, cosine): (f32, f32, f32),
    step: usize,
) -> Result<impl Iterator<Item = Case>> {
    let incident = Medium::new(ior_a, [0.0; 3])?;
    let transmitted = Medium::new(ior_b, [0.16, 0.32, 0.48])?;
    let view = [(1.0 - cosine * cosine).sqrt(), 0.0, cosine, 0.0];
    Ok((0..64).step_by(step).map(move |index| Case {
        material,
        view,
        u: [
            (index as f32 + 0.5) / 64.0,
            (((index * 19) % 64) as f32 + 0.5) / 64.0,
            (((index * 37) % 64) as f32 + 0.5) / 64.0,
            0.0,
        ],
        incident,
        transmitted,
    }))
}

fn representative_cases() -> Result<Vec<Case>> {
    let mut materials = Vec::new();
    for roughness in [0.0, 0.03, 0.3, 0.9] {
        for (metal, sss) in [
            (0.0, 0.0),
            (1.0, 0.0),
            (128.0 / 255.0, 0.0),
            (0.0, 128.0 / 255.0),
        ] {
            materials.push(Material::opaque(
                [0.3, 0.6, 0.8],
                roughness,
                1.5,
                metal,
                sss,
            )?);
        }
        materials.push(Material::dielectric(roughness, None)?);
        materials.push(Material::dielectric(roughness, Some(0.0625))?);
    }
    let mut cases = Vec::new();
    for material in materials {
        for view in MEDIA_AND_VIEWS {
            cases.extend(stratified_cases(material, view, 1)?);
        }
    }
    Ok(cases)
}

fn close(actual: f32, expected: f32) {
    assert!(
        actual.is_finite()
            && expected.is_finite()
            && (actual - expected).abs() <= 3e-5 * expected.abs().max(1.0),
        "{actual} != {expected}"
    );
}

fn density_tolerance(case: &Case, row: &[[f32; 4]; 5]) -> f32 {
    let words = case.material.to_words();
    let roughness = f32::from_bits(words[3]);
    let mut alpha = f64::from(roughness).powi(2);
    let thin = words[8] & 2 != 0;
    if thin {
        let eta =
            f64::from(case.transmitted.to_array()[0]) / f64::from(case.incident.to_array()[0]);
        let eta = eta.max(1.0 / eta);
        alpha *= 3.7 * (eta - 1.0) * (eta - 0.5).powi(2) / eta.powi(3);
    }
    if alpha == 0.0 || alpha >= 0.01 {
        return 3e-5;
    }
    let transmitted = row[2][0].to_bits() & 2 != 0;
    let eta = if !thin && transmitted {
        f64::from(row[0][3])
    } else {
        1.0
    };
    let mut sum_squared = 0.0;
    let mut absolute_squared = 0.0;
    for axis in 0..3 {
        let wi = f64::from(case.view[axis]);
        let mut wo = f64::from(row[0][axis]);
        if thin && transmitted && axis == 2 {
            wo = -wo;
        }
        sum_squared += (wi + eta * wo).powi(2);
        absolute_squared += (wi.abs() + (eta * wo).abs()).powi(2);
    }
    let u = f64::from(f32::EPSILON) * 0.5;
    let gamma8 = 8.0 * u / (1.0 - 8.0 * u);
    let angular_budget = gamma8 * (absolute_squared / sum_squared).sqrt();
    let log_density_budget = 2.0 * (1.0 - alpha * alpha) / alpha * angular_budget;
    (3e-5 + log_density_budget.exp_m1()) as f32
}

#[test]
#[ignore = "需要 Vulkan compute：连续sample与完整闭包边缘eval/pdf一致"]
fn continuous_samples_match_the_evaluated_marginal() -> Result {
    let cases = representative_cases()?;
    let actual = Kernel::new(&cases, false)?.run()?;
    let mut compared = 0;
    let mut deviations = Vec::new();
    let mut maxima = std::collections::BTreeMap::<u32, [f32; 3]>::new();
    for (index, row) in actual.iter().enumerate() {
        let events = row[2][0].to_bits();
        if events == 0 || events & 16 != 0 {
            continue;
        }
        assert!(row[1][3] > 0.0 && row[3][3] > 0.0, "case={index} 连续PDF");
        let tolerance = density_tolerance(&cases[index], row);
        let group = maxima
            .entry(cases[index].material.to_words()[3])
            .or_default();
        for channel in 0..4 {
            let a = row[1][channel];
            let b = row[3][channel];
            let error = (a - b).abs() / b.abs().max(1.0);
            group[usize::from(channel == 3)] = group[usize::from(channel == 3)].max(error);
            assert!(
                a.is_finite() && b.is_finite() && error <= tolerance,
                "case={index}, channel={channel}, error={error}, conditioning budget={tolerance}, input={:?}",
                cases[index]
            );
            if error > 3e-5 {
                deviations.push((error, index, channel, tolerance));
            }
            if channel < 3 {
                let sampled = a / row[1][3];
                let evaluated = b / row[3][3];
                let error = (sampled - evaluated).abs() / evaluated.abs().max(1.0);
                group[2] = group[2].max(error);
                assert!(
                    sampled.is_finite() && evaluated.is_finite() && error <= 3e-5,
                    "case={index}, channel={channel}, response/pdf 误差={error}"
                );
            }
        }
        compared += 1;
    }
    for (roughness, errors) in maxima {
        eprintln!(
            "roughness={} 最大归一化误差 response/pdf/responseOverPdf={errors:?}",
            f32::from_bits(roughness)
        );
    }
    deviations.sort_unstable_by(|a, b| b.0.total_cmp(&a.0));
    for &(error, index, channel, tolerance) in deviations.iter().take(3) {
        eprintln!(
            "case={index}, channel={channel}, error={error}, conditioning budget={tolerance}, input={:?}",
            cases[index]
        );
    }
    assert!(compared > 1000, "连续闭包应实际执行");
    Ok(())
}

#[test]
#[ignore = "需要 Vulkan compute：独立法向Fresnel、TIR与solid/thin介质所有权"]
fn ideal_dielectric_follows_fresnel_eta_and_medium_transition() -> Result {
    let air = Medium::VACUUM;
    let glass = Medium::new(1.5, [0.0; 3])?;
    let solid = Material::dielectric(0.0, None)?;
    let thin = Material::dielectric(0.0, Some(0.0625))?;
    let cases = [
        Case {
            material: solid,
            view: [0.0, 0.0, 1.0, 0.0],
            u: [0.5, 0.5, 0.5, 0.0],
            incident: air,
            transmitted: glass,
        },
        Case {
            material: solid,
            view: [0.0, 0.0, 1.0, 0.0],
            u: [0.5, 0.5, 0.9999, 0.0],
            incident: air,
            transmitted: glass,
        },
        Case {
            material: solid,
            view: [0.96_f32.sqrt(), 0.0, 0.2, 0.0],
            u: [0.5, 0.5, 0.5, 0.0],
            incident: glass,
            transmitted: air,
        },
        Case {
            material: thin,
            view: [0.0, 0.0, 1.0, 0.0],
            u: [0.5, 0.5, 0.5, 0.0],
            incident: air,
            transmitted: glass,
        },
    ];
    let rows = Kernel::new(&cases, false)?.run()?;
    assert_eq!(rows[0][2][0].to_bits(), 2 | 16);
    close(rows[0][0][3], 1.5);
    close(rows[0][0][2], -1.0);
    close(rows[0][1][3], 0.8);
    close(rows[0][1][0] / rows[0][1][3], 1.2 / 2.25);
    assert_eq!(rows[0][4], glass.to_array());
    assert_eq!(rows[1][2][0].to_bits(), 1 | 16);
    close(rows[1][1][3], 0.2);
    assert_eq!(rows[1][4], air.to_array());
    assert_eq!(rows[2][2][0].to_bits(), 1 | 16);
    close(rows[2][1][3], 1.0);
    assert_eq!(rows[2][4], glass.to_array());
    assert_eq!(rows[3][2][0].to_bits(), 2 | 16);
    close(rows[3][0][3], 1.0);
    assert_eq!(rows[3][4], air.to_array());
    Ok(())
}

#[test]
#[ignore = "requires Vulkan"]
fn thin_subsurface_uses_its_linear_albedo() -> Result {
    let mut cases = Vec::new();
    let mut expected = Vec::new();
    let base = [0.5, 0.25, 0.125];
    for (weight, explicit) in [
        (1., None),
        (1., Some([0., 0.5, 1.])),
        (0.5, Some([1., 0., 0.])),
    ] {
        let mut material = Material::opaque(base, 0., 1., 0., weight)?;
        if let Some(color) = explicit {
            material = material.with_subsurface_color(color)?;
        }
        let albedo = explicit.unwrap_or(base);
        // 上层 IOR 匹配；混合器按两个漫射分量的方向能量均值选样。
        let energy = weight * albedo.iter().sum::<f32>();
        let p_sss = energy / (energy + (1. - weight) * base.iter().sum::<f32>());
        for (side, probability) in [(1., 2. / 3.), (-1., 1. / 3.)] {
            cases.push(Case {
                material,
                view: [0., 0., 1., 0.],
                u: [0., 0., side, 2.],
                incident: Medium::VACUUM,
                transmitted: Medium::VACUUM,
            });
            let lambert = if side > 0. { 1. } else { 0. };
            let mut row = [0.; 4];
            for channel in 0..3 {
                row[channel] = ((1. - weight) * base[channel] * lambert
                    + weight * albedo[channel] * probability)
                    * std::f32::consts::FRAC_1_PI;
            }
            row[3] = ((1. - p_sss) * lambert + p_sss * probability) * std::f32::consts::FRAC_1_PI;
            expected.push(row);
        }
    }
    for (row, expected) in Kernel::new(&cases, false)?.run()?.iter().zip(expected) {
        for (actual, expected) in row[3].into_iter().zip(expected) {
            close(actual, expected);
        }
    }
    Ok(())
}

#[test]
#[ignore = "requires Vulkan"]
fn fractional_metal_uses_directional_energy_for_mass_and_continuous_density() -> Result {
    let material = Material::opaque([0.25; 3], 0., 1., 0.5, 1.)?.with_subsurface_color([1.; 3])?;
    // 法向入射、光滑 GGX 的 RoboCute 方向反照率拟合，介电端 IOR 匹配且薄层能量为 1。
    let a = ((29.34_f32 - 0.6303 + 0.1003) / (28.96 - 1.765 + 1.)).clamp(0., 1.);
    let b = ((1.424_f32 - 2.323 + 0.9345) / (13.08 + 0.2281 + 1.)).clamp(0., 1.);
    let energy = 0.25 * a + b;
    let pm = energy / (1. + energy);
    let cases: Vec<_> = (0..128)
        .map(|i| Case {
            material,
            view: [0., 0., 1., 0.],
            u: [0.31, 0.42, (i as f32 + 0.5) / 128., 0.],
            incident: Medium::VACUUM,
            transmitted: Medium::VACUUM,
        })
        .collect();
    for (case, row) in cases.iter().zip(Kernel::new(&cases, false)?.run()?) {
        let delta = row[2][0].to_bits() & 16 != 0;
        assert_eq!(delta, case.u[2] < pm);
        if delta {
            close(row[1][3], pm);
            close(row[1][0], 0.125);
        } else {
            let z = row[0][2];
            let side_probability = if z > 0. { 2. / 3. } else { 1. / 3. };
            close(
                row[1][3],
                (1. - pm) * side_probability * z.abs() * std::f32::consts::FRAC_1_PI,
            );
            close(row[1][3], row[3][3]);
        }
    }
    Ok(())
}

fn half(bits: u16) -> f32 {
    let sign = if bits & 0x8000 == 0 { 1.0 } else { -1.0 };
    let exponent = ((bits >> 10) & 31) as i32;
    let mantissa = f32::from(bits & 1023);
    if exponent == 0 {
        sign * mantissa * 2.0_f32.powi(-24)
    } else {
        sign * (1.0 + mantissa / 1024.0) * 2.0_f32.powi(exponent - 15)
    }
}

#[test]
#[ignore = "需要 Vulkan compute：原始HALF4表的D3轴序、采样和上传"]
fn real_energy_texture_preserves_selected_half4_texels() -> Result {
    let mut cases = Vec::new();
    let mut expected = Vec::new();
    for (x, y, z) in [
        (0, 0, 0),
        (43, 31, 158),
        (21, 15, 48),
        (5, 20, 62),
        (35, 2, 111),
    ] {
        cases.push(Case {
            material: Material::opaque([0.5; 3], 0.5, 1.5, 0.0, 0.0)?,
            view: [
                (x as f32 + 0.5) / 44.0,
                (y as f32 + 0.5) / 32.0,
                (z as f32 + 0.5) / 159.0,
                0.0,
            ],
            u: [0.0, 0.0, 0.0, 1.0],
            incident: Medium::VACUUM,
            transmitted: Medium::VACUUM,
        });
        let offset = ((z * 32 + y) * 44 + x) * 8;
        expected.push(std::array::from_fn::<_, 4, _>(|c| {
            let bytes = &openpbr::energy_bytes()[offset + c * 2..offset + c * 2 + 2];
            half(u16::from_le_bytes([bytes[0], bytes[1]]))
        }));
    }
    for (row, expected) in Kernel::new(&cases, false)?.run()?.iter().zip(expected) {
        for channel in 0..4 {
            close(row[0][channel], expected[channel]);
        }
    }
    Ok(())
}

#[test]
#[ignore = "需要 Vulkan compute：保守连续支持域与通用闭包评估"]
fn continuous_support_preserves_scattering_directions() -> Result {
    let color = [0.3, 0.6, 0.8];
    let diffuse = Material::opaque(color, 0.3, 1.5, 0.0, 0.0)?;
    let metal = Material::opaque(color, 0.3, 1.5, 1.0, 0.0)?;
    let mixed = Material::opaque(color, 0.3, 1.5, 128.0 / 255.0, 0.0)?;
    let subsurface = Material::opaque(color, 0.3, 1.5, 0.0, 128.0 / 255.0)?;
    let mixed_subsurface = Material::opaque(color, 0.3, 1.5, 128.0 / 255.0, 128.0 / 255.0)?;
    let metal_with_subsurface = Material::opaque(color, 0.3, 1.5, 1.0, 128.0 / 255.0)?;
    let solid = Material::dielectric(0.3, None)?;
    let thin = Material::dielectric(0.3, Some(0.0625))?;
    let front = [0.0, 0.0, 1.0];
    let back = [0.0, 0.0, -1.0];
    // 同一焦点：快判不得拒绝闭包已有的连续散射；true 仍允许 tangent 零响应。
    let queries = [
        ("diffuse/back", diffuse, front, back, false, false),
        ("metal/back", metal, front, back, false, false),
        ("mixed/back", mixed, front, back, false, false),
        (
            "metal+SSS/back",
            metal_with_subsurface,
            front,
            back,
            false,
            false,
        ),
        ("diffuse/front", diffuse, front, front, true, true),
        ("SSS/back", subsurface, front, back, true, true),
        ("mixed+SSS/back", mixed_subsurface, front, back, true, true),
        ("solid/back", solid, front, back, true, true),
        ("thin/back", thin, front, back, true, true),
        ("tangent", diffuse, front, [1.0, 0.0, 0.0], true, false),
        ("reversed/back", diffuse, back, front, false, false),
        ("reversed/front", diffuse, back, back, true, true),
    ];
    let transmitted = Medium::new(1.5, [0.16, 0.32, 0.48])?;
    let cases: Vec<_> = queries
        .iter()
        .map(|(_, material, view, direction, _, _)| Case {
            material: *material,
            view: [view[0], view[1], view[2], 0.0],
            u: [direction[0], direction[1], direction[2], 2.0],
            incident: Medium::VACUUM,
            transmitted,
        })
        .collect();
    let actual = Kernel::new(&cases, false)?.run()?;
    for (query, a) in queries.iter().zip(&actual) {
        let (label, _, _, _, may_evaluate, positive) = query;
        assert_eq!(a[2][1].to_bits(), u32::from(*may_evaluate), "{label}");
        if !*may_evaluate {
            assert_eq!(a[3], [0.0; 4], "{label} 被拒绝的方向");
        }
        if *positive {
            assert!(
                a[3][..3].iter().any(|value| *value > 0.0) && a[3][3] > 0.0,
                "{label} 连续散射不能因快判消失"
            );
        }
    }
    Ok(())
}

// 仅用于本 fixture 的 f32 舍入模型，不是所有 GPU 的精度保证或生产输入修复。
// D(theta)=alpha²/[pi*(alpha²*cos²(theta)+sin²(theta))²]，
// |d log(D)/d theta|<=2*(1-alpha²)/alpha。half-vector 的相消条件数为
// ||abs(wi)+abs(eta*wo)||/||wi+eta*wo||；gamma(8) 为反射／重建链的舍入预算。
// 它只放大窄高光的原始密度比较；response/pdf 仍维持严格阈值。
fn specialized_cases(capability: usize) -> Result<Vec<Case>> {
    let color = [0.3, 0.6, 0.8];
    let roughnesses = if capability >= 5 {
        &[0.0, 0.003, 0.0099][..]
    } else {
        &[0.0, 0.003, 0.0099, 0.01, 0.03, 0.3, 0.9][..]
    };
    let mut materials = Vec::new();
    for &roughness in roughnesses {
        match capability {
            0 => materials.push((Material::opaque(color, roughness, 1.5, 0.0, 0.0)?, false)),
            1 => {
                for sss in [0.0, 128.0 / 255.0, 1.0] {
                    let material = Material::opaque(color, roughness, 1.5, 0.0, sss)?;
                    materials.push((material, false));
                    materials.push((material.with_subsurface_color([0.0, 0.25, 1.0])?, false));
                }
            }
            2 | 5 => materials.push((Material::opaque(color, roughness, 1.5, 1.0, 0.0)?, false)),
            3 | 6 => materials.push((Material::dielectric(roughness, None)?, false)),
            4 | 7 => materials.push((Material::dielectric(roughness, Some(0.0625))?, false)),
            _ => unreachable!("本测试只枚举公开的八个类别"),
        }
    }
    if capability == 6 {
        materials.push((Material::dielectric(0.9, None)?, true));
    }
    let mut cases = Vec::new();
    for (material, index_matched_only) in materials {
        for view in MEDIA_AND_VIEWS
            .into_iter()
            .chain([(1.5, 1.5, 0.6), (1.0, 1.5, -0.2)])
        {
            if !index_matched_only || view.0 == view.1 {
                cases.extend(stratified_cases(material, view, 4)?);
            }
        }
    }
    if capability == 4 {
        // 反向 IOR 的除法再倒数会落在 thin alpha 阈值下侧。
        for choice in [0.001, 0.5] {
            cases.push(Case {
                material: Material::dielectric(f32::from_bits(0x3c72_a950), Some(0.0625))?,
                view: [0.6, 0.0, 0.8, 0.0],
                u: [0.3, 0.7, choice, 0.0],
                incident: Medium::new(1.41688, [0.0; 3])?,
                transmitted: Medium::new(1.0, [0.16, 0.32, 0.48])?,
            });
        }
    }
    Ok(cases)
}

const SPECIALIZATIONS: &[&[u8]] = &[
    include_bytes!(concat!(env!("OUT_DIR"), "/specialized-0.spv")),
    include_bytes!(concat!(env!("OUT_DIR"), "/specialized-1.spv")),
    include_bytes!(concat!(env!("OUT_DIR"), "/specialized-2.spv")),
    include_bytes!(concat!(env!("OUT_DIR"), "/specialized-3.spv")),
    include_bytes!(concat!(env!("OUT_DIR"), "/specialized-4.spv")),
    include_bytes!(concat!(env!("OUT_DIR"), "/specialized-5.spv")),
    include_bytes!(concat!(env!("OUT_DIR"), "/specialized-6.spv")),
    include_bytes!(concat!(env!("OUT_DIR"), "/specialized-7.spv")),
];
#[test]
#[ignore = "需要 Vulkan compute：八类编译期闭包与通用闭包物理输出一致"]
fn specialized_closures_match_generic() -> Result {
    for (capability, shader) in SPECIALIZATIONS.iter().enumerate() {
        let cases = specialized_cases(capability)?;
        let actual = Kernel::from_shader(&cases, false, shader)?.run()?;
        let reference = Kernel::new(&cases, false)?.run()?;
        for (index, (a, b)) in actual.iter().zip(reference).enumerate() {
            assert_eq!(
                a[2][0].to_bits(),
                b[2][0].to_bits(),
                "cap={capability} case={index} event"
            );
            for row in [0, 1, 3, 4] {
                for channel in 0..4 {
                    let a = a[row][channel];
                    let b = b[row][channel];
                    assert!(
                        a.is_finite() && b.is_finite() && (a - b).abs() <= 3e-5 * b.abs().max(1.0),
                        "cap={capability} case={index}, row={row}, channel={channel}, port={a}, reference={b}, input={:?}",
                        cases[index]
                    );
                }
            }
        }
    }
    Ok(())
}
