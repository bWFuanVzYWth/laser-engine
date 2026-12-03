param([Parameter(Mandatory)][string]$Out)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
# 从仓库根目录运行；每次实验放入新的目录。
New-Item -ItemType Directory -Path $Out | Out-Null
cargo build --release -p render_analysis -p restir_experiment
$render = './target/release/restir_experiment.exe'
$analysis = './target/release/render_analysis.exe'
$variants = 'baseline','mcmc','conditional','compatibility','rgb'
& $render reference --seed 9123456 --frames 16384 --output "$Out/reference.pfm"
foreach ($variant in $variants) {
    foreach ($seed in 10101,707070) {
        & $render $variant --seed $seed --frames-dir "$Out/$variant-$seed"
    }
    & $analysis noise "$Out/$variant-10101" "$Out/$variant-707070" "$Out/reference.pfm" --threshold 0.25 > "$Out/$variant-noise.csv"
    & $analysis covariance "$Out/$variant-10101" "$Out/$variant-707070" > "$Out/$variant-cov.csv"
}
foreach ($round in 1..5) {
    foreach ($i in 0..4) {
        $variant = $variants[($i+$round)%5]
        & $render $variant --frames 512 >> "$Out/$variant-time.txt"
    }
}
python experiment/report.py $Out
