// 每块独占一个区间/样本分片；FP64 显式归并，不使用原子操作。
extern "C" __global__ void pair_costs(const float *truth, const float *spectral,
                                      const float *normalizer, const float *nm, const int *pairs,
                                      int samples, int tiles, double *out) {
    int pair = blockIdx.x, tile = blockIdx.y, tid = threadIdx.x;
    int a = pairs[2 * pair], b = pairs[2 * pair + 1];
    double value[3] = {0., 0., 0.};
    for (int s = tile * blockDim.x + tid; s < samples; s += tiles * blockDim.x) {
        float lo = truth[a * samples + s], hi = truth[b * samples + s];
        for (int w = 0; w < 41; ++w) {
            if (w == a || w == b)
                continue;
            float t = logf(nm[w] / nm[a]) / logf(nm[b] / nm[a]);
            float estimate = lo <= 0.f || hi <= 0.f
                                 ? fmaxf(lo + t * (hi - lo), 0.f)
                                 : expf(logf(fmaxf(lo, 1.17549435e-38f)) * (1.f - t) +
                                        logf(fmaxf(hi, 1.17549435e-38f)) * t);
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
