# Verify the guided file splitter

Run these checks in Quarry on both macOS and Linux. Use a fresh directory on each machine.

```sh
RUN_DIR=$(mktemp -d /tmp/quarry-verify-split-XXXXXX)
mkdir "$RUN_DIR/fixtures" "$RUN_DIR/destination"
```

## Split a filtered document with a frozen header

- **Prepare a filtered file with a frozen preamble.** Create this four-row CSV in the fixtures directory.

  ```sh
  printf 'Report,June\nid,group\n1,keep\n2,hide\n3,keep\n4,hide\n' > "$RUN_DIR/fixtures/visits.csv"
  ```

- **Include the working header and all data rows.** Open `visits.csv`. In **Format**, choose **Header offset → 1 preamble row** and **Header → First row is header**, then **Reopen**. Double-click `June` in H1, change it to `July` and apply the edit. Leave the tab unsaved. Use **Query** to apply `group == "keep"` and confirm the grid shows IDs 1 and 3. Choose **File → Split File…**. Capture its explanation that hidden rows are included and the header setting applies to the frozen preamble.
- **Choose the destination.** Confirm **New folder name** initially shows `visits_parts`. Use **Choose Location…** to select the empty `$RUN_DIR/destination` parent. Enter `June visits` as the new folder name, `2` as the rows per part and `END` as the footer. A single-field footer is sufficient for this check.
- **Publish all three header choices.** For each row below, choose **Check Split**. Confirm the preview shows four data rows, two parts and the expected bytes. Check that the named folder is still absent, then choose **Split**. Use **Change Settings** between runs. Keep the parent, row count and footer the same.

  | Headers | New folder name | Preview bytes |
  | --- | --- | ---: |
  | Every file | June visits | 78 |
  | First file only | first | 57 |
  | No headers | none | 36 |

- **Compare all six output files.** Each part should include one visible row and one row hidden by the filter. The header band should contain the unsaved edit wherever headers were requested.

  ```sh
  python3 - "$RUN_DIR" <<'PY'
  from pathlib import Path
  import sys

  run = Path(sys.argv[1])
  band = b"Report,July\nid,group\n"
  rows = [b"1,keep\n2,hide\n", b"3,keep\n4,hide\n"]
  for name, prefixes in [("June visits", [band, band]), ("first", [band, b""]), ("none", [b"", b""])]:
      parts = sorted((run / "destination" / name).iterdir())
      assert [p.name for p in parts] == ["part-1.csv", "part-2.csv"], parts
      for part, prefix, data in zip(parts, prefixes, rows):
          assert part.read_bytes() == prefix + data + b"END\n", part
  assert (run / "fixtures/visits.csv").read_bytes() == b"Report,June\nid,group\n" + b"".join(rows)
  PY
  ```

  Close the synthetic tab and discard its unsaved edit after the comparison.

## Edit a trailing empty field on a ragged file

Create a separate fixture with `printf 'id,note\n1\n2,\n3,present\n' > "$RUN_DIR/fixtures/ragged-edit.csv"`. Open it and double-click the blank `note` beside ID 1. Confirm the message “This row has no cell in this file column.” Double-click the blank beside ID 2, enter `filled` and apply the edit. Close the dirty tab, choose **Save**, then compare the saved bytes with `printf 'id,note\n1\n2,filled\n3,present\n' | cmp - "$RUN_DIR/fixtures/ragged-edit.csv"`.
