// 一个线程块只写自己的局部代价；显式归并，无原子操作和跨块共享写入。
extern "C" __global__ void pair_costs(const float *logs, const float *truth, const float *spectral,
                                      const float *normalizer, const float *log_nm,
                                      const int *pairs, int samples, int tiles, double *out) {
    int pair = blockIdx.x, tile = blockIdx.y, tid = threadIdx.x;
    int a = pairs[2 * pair], b = pairs[2 * pair + 1];
    double value[3] = {0., 0., 0.};
    for (int s = tile * blockDim.x + tid; s < samples; s += tiles * blockDim.x) {
        float lo = logs[a * samples + s], hi = logs[b * samples + s];
        for (int w = 0; w < 41; ++w) {
            if (w == a || w == b)
                continue;
            float t = (log_nm[w] - log_nm[a]) / (log_nm[b] - log_nm[a]);
            float estimate = fmaxf(__expf(lo + t * (hi - lo)) - 1e-30f, 0.f);
            double error = double(estimate) - truth[w * samples + s];
            int region = w < a ? 0 : w > b ? 2 : 1;
            value[region] += error * error * spectral[w] * normalizer[s];
        }
    }
    __shared__ double reduced[3][256];
    for (int c = 0; c < 3; ++c)
        reduced[c][tid] = value[c];
    __syncthreads();
    for (int step = 128; step; step /= 2) {
        if (tid < step)
            for (int c = 0; c < 3; ++c)
                reduced[c][tid] += reduced[c][tid + step];
        __syncthreads();
    }
    if (tid == 0)
        for (int c = 0; c < 3; ++c)
            out[(pair * tiles + tile) * 3 + c] = reduced[c][0];
}

extern "C" __global__ void candidate_costs(const float *logs, const float *truth,
                                           const float *spectral, const float *rgb_weights,
                                           const float *normalizer, const float *rgb_normalizer,
                                           const int *left, const int *right, const float *fraction,
                                           int samples, int tiles, double *out) {
    int candidate = blockIdx.x, tile = blockIdx.y, tid = threadIdx.x;
    double loss = 0.;
    for (int s = tile * blockDim.x + tid; s < samples; s += tiles * blockDim.x) {
        double spectrum_loss = 0.;
        double rgb[3] = {0., 0., 0.};
        for (int w = 0; w < 41; ++w) {
            int index = candidate * 41 + w;
            float lo = logs[left[index] * samples + s];
            float hi = logs[right[index] * samples + s];
            float estimate = fmaxf(__expf(lo + fraction[index] * (hi - lo)) - 1e-30f, 0.f);
            double error = double(estimate) - truth[w * samples + s];
            spectrum_loss += error * error * spectral[w];
            for (int c = 0; c < 3; ++c)
                rgb[c] += error * rgb_weights[3 * w + c];
        }
        loss += .25 * spectrum_loss * normalizer[s] +
                (rgb[0] * rgb[0] + rgb[1] * rgb[1] + rgb[2] * rgb[2]) * rgb_normalizer[s];
    }
    __shared__ double reduced[256];
    reduced[tid] = loss;
    __syncthreads();
    for (int step = 128; step; step /= 2) {
        if (tid < step)
            reduced[tid] += reduced[tid + step];
        __syncthreads();
    }
    if (tid == 0)
        out[candidate * tiles + tile] = reduced[0];
}
