use std::time::Instant;
pub(super) const HISTORY: usize = 126;
pub(super) struct Stats {
    samples: [f32; HISTORY],
    cursor: usize,
    pub(super) len: usize,
    pub(super) last: Option<Instant>,
    pub(super) fps: f32,
    pub(super) p95: f32,
    pub(super) worst: f32,
    pub(super) build: f32,
    pub(super) prepare: f32,
    pub(super) gpu: f32,
}
impl Stats {
    pub(super) fn new() -> Self {
        Self {
            samples: [0.; HISTORY],
            cursor: 0,
            len: 0,
            last: None,
            fps: 0.,
            p95: 0.,
            worst: 0.,
            build: 0.,
            prepare: 0.,
            gpu: 0.,
        }
    }
    pub(super) fn history(&self) -> impl Iterator<Item = f32> + '_ {
        self.samples[self.cursor..]
            .iter()
            .chain(&self.samples[..self.cursor])
            .copied()
    }
    pub(super) fn tick(&mut self, now: Instant) -> f32 {
        let Some(last) = self.last.replace(now) else {
            return 0.;
        };
        let dt = (now - last).as_secs_f32() * 1000.;
        self.samples[self.cursor] = dt;
        self.cursor = (self.cursor + 1) % HISTORY;
        self.len = (self.len + 1).min(HISTORY);
        let mut sorted = self.samples;
        let slice = &mut sorted[..self.len];
        slice.sort_unstable_by(f32::total_cmp);
        self.p95 = slice[(self.len * 95).div_ceil(100) - 1];
        self.worst = slice[self.len - 1];
        self.fps = 1000. * self.len as f32 / slice.iter().sum::<f32>().max(0.001);
        dt * 0.001
    }
}
