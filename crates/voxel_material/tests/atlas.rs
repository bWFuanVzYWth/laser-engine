use voxel_material::{Atlas, Medium, Sheet, Sprite};

fn optical() -> Sheet {
    Sheet {
        size: [32, 16],
        sprites: [Medium::Water, Medium::Glass]
            .into_iter()
            .enumerate()
            .map(|(i, medium)| Sprite {
                rect: [i as u32 * 16, 0, 16, 16],
                medium: Some(medium),
                preset: None,
            })
            .collect(),
    }
}

#[test]
fn optical_directory_has_no_bundled_planes() {
    let atlas = Atlas::new(optical(), Sheet::EMPTY, &[]).unwrap();
    let words = atlas.gpu_words();
    assert_eq!(words[0] as usize, words.len());
    assert_eq!(atlas.matched(), [0, 0]);
    let optics = words[7] as usize;
    assert_eq!(words[optics..optics + 2], [0x80080008, 0x40080018]);
}

#[test]
fn stained_glass_preserves_both_full_width_coordinates() {
    let atlas = Atlas::new(
        Sheet {
            size: [16384, 16384],
            sprites: vec![Sprite {
                rect: [16128, 16128, 256, 256],
                medium: Some(Medium::StainedGlass),
                preset: None,
            }],
        },
        Sheet::EMPTY,
        &[],
    )
    .unwrap();
    let words = atlas.gpu_words();
    let entry = words[words[7] as usize + 64 * 64 - 1];
    assert_eq!(entry & 0x3fff, 16256);
    assert_eq!((entry >> 16) & 0x3fff, 16256);
    assert_eq!(entry & 0xc000_c000, 0x4000_4000);
}

#[test]
fn invalid_rectangles_media_and_records_are_rejected() {
    let mut blocks = optical();
    blocks.sprites[1].medium = Some(Medium::GlassEdge {
        face_center: [32, 8],
        stained: true,
    });
    assert!(Atlas::new(blocks, Sheet::EMPTY, &[]).is_err());
    let mut blocks = optical();
    blocks.sprites[1].rect[0] += 1;
    assert!(Atlas::new(blocks, Sheet::EMPTY, &[]).is_err());
    assert!(Atlas::new(Sheet::EMPTY, optical(), &[]).is_err());
    let mut blocks = optical();
    blocks.sprites[0].preset = Some(0);
    assert!(Atlas::new(blocks, Sheet::EMPTY, &[]).is_err());
}
