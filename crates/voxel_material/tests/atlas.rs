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
fn invalid_rectangles_media_and_records_are_rejected() {
    let mut blocks = optical();
    blocks.sprites[1].rect[0] += 1;
    assert!(Atlas::new(blocks, Sheet::EMPTY, &[]).is_err());
    assert!(Atlas::new(Sheet::EMPTY, optical(), &[]).is_err());
    let mut blocks = optical();
    blocks.sprites[0].preset = Some(0);
    assert!(Atlas::new(blocks, Sheet::EMPTY, &[]).is_err());
}
