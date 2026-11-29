# Fixtures

Generate synthetic fixtures on the test machine. The generator creates or truncates its output file. Use a new directory for each run.

```bash
mkdir -p fixtures/generated
fixture_dir=$(mktemp -d fixtures/generated/run.XXXXXX)
cargo run --locked --release -p quarry-cli --bin quarry -- generate \
  --size 10MB --columns 40 --delimiter , \
  --output "$fixture_dir/sample.csv" --seed 1
```

The mixed deterministic profile includes quoted delimiters, escaped quotes,
embedded newlines, variable values, and periodic long fields.

Increase `--size` for large-file runs. For measurements against the published datasets, follow the [benchmark guide](../docs/BENCHMARK_DATASETS.md).
