# Evidence: terminal-frame-compositor

## 1.1 Baseline (2026-12-07, HEAD 0eaaffd, before any change)

Harness as in RE-09: `scripts/perf/terminal-cpu.sh` and `scripts/perf/ghostty-cpu.sh --cols 114 --rows 49`, Made's default grid 114×49, 3 runs each, interleaved per workload, Ghostty 1.4.0.

| Workload | Made instr/s (G) | Ghostty | Made vs Ghostty |
|---|---|---|---|
| spinner 20 Hz | 0.057 | 0.050 | +14% |
| stream 20 Hz | 0.081 | 0.130 | −38% |
| stream 100 Hz | 0.304 | 0.521 | −42% |

The spinner gap is smaller than the +27% recorded at archive time (0.065, a median including one 0.081 run); here the three Made runs read 0.067, 0.057, 0.057.

Per-run output:

```
made    workload=spinner hz=20 run=1 ginstr_s=0.067 gcycles_s=0.085 cpu=3.5 nj_s=1442318 grid=114x49 ticks_s=18.7
made    workload=spinner hz=20 run=2 ginstr_s=0.057 gcycles_s=0.073 cpu=3.5 nj_s=114911 grid=114x49 ticks_s=18.7
made    workload=spinner hz=20 run=3 ginstr_s=0.057 gcycles_s=0.075 cpu=3.5 nj_s=116895 grid=114x49 ticks_s=18.7
made    median_ginstr_s=0.057 median_gcycles_s=0.075 median_cpu=3.5
ghostty workload=spinner hz=20 run=1 ginstr_s=0.050 gcycles_s=0.063 cpu=2.9 nj_s=1984301 grid=114x49 ticks_s=18.7
ghostty workload=spinner hz=20 run=2 ginstr_s=0.050 gcycles_s=0.067 cpu=2.9 nj_s=2168746 grid=114x49 ticks_s=18.7
ghostty workload=spinner hz=20 run=3 ginstr_s=0.049 gcycles_s=0.062 cpu=2.9 nj_s=1785349 grid=114x49 ticks_s=18.6
ghostty median_ginstr_s=0.050 median_gcycles_s=0.063 median_cpu=2.9
made    workload=stream hz=20 run=1 ginstr_s=0.082 gcycles_s=0.083 cpu=3.9 nj_s=659199 grid=114x49 ticks_s=18.6
made    workload=stream hz=20 run=2 ginstr_s=0.081 gcycles_s=0.075 cpu=3.1 nj_s=114376 grid=114x49 ticks_s=18.7
made    workload=stream hz=20 run=3 ginstr_s=0.081 gcycles_s=0.067 cpu=2.5 nj_s=117314 grid=114x49 ticks_s=18.6
made    median_ginstr_s=0.081 median_gcycles_s=0.075 median_cpu=3.1
ghostty workload=stream hz=20 run=1 ginstr_s=0.130 gcycles_s=0.065 cpu=2.5 nj_s=1792663 grid=114x49 ticks_s=18.8
ghostty workload=stream hz=20 run=2 ginstr_s=0.138 gcycles_s=0.072 cpu=2.8 nj_s=2648535 grid=114x49 ticks_s=18.7
ghostty workload=stream hz=20 run=3 ginstr_s=0.129 gcycles_s=0.069 cpu=2.3 nj_s=2015509 grid=114x49 ticks_s=18.7
ghostty median_ginstr_s=0.130 median_gcycles_s=0.069 median_cpu=2.5
made    workload=stream hz=100 run=1 ginstr_s=0.305 gcycles_s=0.234 cpu=8.6 nj_s=447921 grid=114x49 ticks_s=82.5
made    workload=stream hz=100 run=2 ginstr_s=0.304 gcycles_s=0.237 cpu=8.4 nj_s=421856 grid=114x49 ticks_s=82.4
made    workload=stream hz=100 run=3 ginstr_s=0.303 gcycles_s=0.242 cpu=8.3 nj_s=446431 grid=114x49 ticks_s=82.6
made    median_ginstr_s=0.304 median_gcycles_s=0.237 median_cpu=8.4
ghostty workload=stream hz=100 run=1 ginstr_s=0.532 gcycles_s=0.229 cpu=7.8 nj_s=5886601 grid=114x49 ticks_s=82.8
ghostty workload=stream hz=100 run=2 ginstr_s=0.520 gcycles_s=0.208 cpu=7.7 nj_s=4872091 grid=114x49 ticks_s=82.8
ghostty workload=stream hz=100 run=3 ginstr_s=0.521 gcycles_s=0.209 cpu=7.7 nj_s=4747234 grid=114x49 ticks_s=82.9
ghostty median_ginstr_s=0.521 median_gcycles_s=0.209 median_cpu=7.7
```
