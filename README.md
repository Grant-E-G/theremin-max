# theremin-max

Loop 0: no field solver. We approximate antenna–hand capacitance as

C_ant(d) = k / (d + d0)

and use an LC oscillator for the variable RF:

f_var(d) = 1 / (2π √( L * (C0 + C_ant(d)) ))

A fixed reference oscillator f_ref heterodynes with f_var to produce audible beat f_audio(t) = |f_var - f_ref|. The left hand controls volume (amplitude envelope).

## Build & run

```bash
cargo run --release -- \
  --out-wav out.wav \
  --out-csv trace.csv \
  --seconds 10 \
  --mode gliss \
  --f-ref 500000.0 \
  --L 100e-6 \
  --C0 10e-12 \
  --k 3e-12 \
  --d0 0.03 \
  --dmin 0.10 \
  --dmax 0.60
