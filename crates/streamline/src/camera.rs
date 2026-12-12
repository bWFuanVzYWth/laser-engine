use crate::Frame;
use glam::{Mat4, Vec4};
type Camera = [[f32; 4]; 4];
fn projection(c: Camera) -> (Mat4, Mat4) {
    let [pos, forward, right, up] = c.map(|v| Vec4::from_array(v).truncate());
    let pose = Mat4::from_cols(
        right.normalize().extend(0.),
        up.normalize().extend(0.),
        forward.normalize().extend(0.),
        pos.extend(1.),
    );
    let projection = Mat4::perspective_lh(
        2. * up.length().atan(),
        right.length() / up.length(),
        0.01,
        1e6,
    );
    (pose, projection)
}
fn halton(mut n: u32, base: u32) -> f32 {
    let mut weight = 1.;
    let mut value = 0.;
    while n != 0 {
        weight /= base as f32;
        value += weight * (n % base) as f32;
        n /= base;
    }
    value - 0.5
}
/// 从两帧世界空间针孔相机生成 RR 所需的变换和传给光线生成器的像素抖动。
/// 四行依次为眼点、单位前向、带半视场尺度的右向和上向。输入为未抖动的相机。
/// 不可逆矩阵或空视口返回 None，不改变上次提交的帧。
pub fn perspective_frame(
    current: Camera,
    prior: Camera,
    frame: u32,
    reset: bool,
    output_width: u32,
    input_width: u32,
    fixed_jitter: Option<[f32; 2]>,
) -> Option<(Frame, [f32; 2])> {
    if input_width == 0 || output_width == 0 {
        return None;
    }
    let (camera, proj) = projection(current);
    let (previous, old_proj) = projection(prior);
    let view = camera.inverse();
    let clip_to_previous = old_proj * previous.inverse() * camera * proj.inverse();
    let xyz = |v: [f32; 4]| Vec4::from_array(v).truncate();
    let up = xyz(current[3]);
    let right = xyz(current[2]);
    let ratio = output_width as f32 / input_width as f32;
    let phases = (8. * ratio * ratio).round().max(1.) as u32;
    let phase = frame % phases + 1;
    let jitter = fixed_jitter.unwrap_or([halton(phase, 2), halton(phase, 3)]);
    if !clip_to_previous.is_finite()
        || !proj.is_finite()
        || !view.is_finite()
        || !proj.inverse().is_finite()
    {
        return None;
    }
    Some((
        Frame {
            command: 0,
            index: frame,
            reset: u32::from(reset),
            jitter: jitter.map(|x| -x),
            near_plane: 0.01,
            far_plane: 1e6,
            fov: 2. * up.length().atan(),
            aspect: right.length() / up.length(),
            position: xyz(current[0]).to_array(),
            up: up.normalize().to_array(),
            right: right.normalize().to_array(),
            forward: xyz(current[1]).normalize().to_array(),
            world_to_view: view.to_cols_array(),
            view_to_world: camera.to_cols_array(),
            view_to_clip: proj.to_cols_array(),
            clip_to_view: proj.inverse().to_cols_array(),
            clip_to_previous: clip_to_previous.to_cols_array(),
            previous_to_clip: (proj * view * previous * old_proj.inverse()).to_cols_array(),
            images: Default::default(),
        },
        jitter,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    const BASIS: Camera = [
        [0., 0., 0., 0.],
        [0., 0., 1., 0.],
        [1., 0., 0., 0.],
        [0., 0.5, 0., 0.],
    ];
    #[test]
    fn invalid_view_or_extent_has_no_frame() {
        for invalid in [[[0.; 4]; 4], [[f32::NAN; 4]; 4]] {
            assert!(perspective_frame(invalid, BASIS, 0, false, 1, 1, None).is_none());
            assert!(perspective_frame(BASIS, invalid, 0, false, 1, 1, None).is_none());
        }
        assert!(perspective_frame(BASIS, BASIS, 0, false, 1, 0, None).is_none());
    }
    #[test]
    fn jitter_repeats_and_reverse_transform_undoes_strafe() {
        let mut cam = BASIS;
        cam[0][0] = 0.75;
        let (frame, jitter) = perspective_frame(cam, BASIS, 0, true, 1920, 960, None).unwrap();
        let (_, next) = perspective_frame(cam, BASIS, 32, false, 1920, 960, None).unwrap();
        assert_eq!(next, jitter);
        assert_eq!(frame.reset, 1);
        assert_eq!(frame.jitter, jitter.map(|v| -v));
        let a = Mat4::from_cols_array(&frame.clip_to_previous);
        let b = Mat4::from_cols_array(&frame.previous_to_clip);
        assert!((b * a).abs_diff_eq(Mat4::IDENTITY, 1e-4));
    }
}
