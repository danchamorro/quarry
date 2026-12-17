# Verify CSV to JSON and JSON Lines

Use a fresh directory on macOS and Linux. Use the desktop application and `quarry` CLI from the same build. Capture the starting grid, the mapping before and after correction, validation results, and the files produced on each platform. Keep evidence outside the disposable directory.

## Create synthetic inputs

If you already have a disposable `RUN_DIR`, keep it. The following commands need a shell and Python 3.

```sh
if [ -z "${RUN_DIR:-}" ]; then RUN_DIR=$(mktemp -d /tmp/quarry-verify-json-XXXXXX); fi
mkdir -p "$RUN_DIR/fixtures"
cd "$RUN_DIR/fixtures"
cat > "api-orders.csv" <<'CSV'
order_id,customer_name,ship_city,amount,paid,tags,metadata,private_note
00042,Ada,Oslo,19.95,true,fragile|gift,"{""size"":""S""}",Internal
00043,Noor,Lima,9.50,false,local|rush,"{""size"":""M""}",Private
00044,Renée,Montréal,119.40,true,priority|local,"{""size"":""L""}",Internal
00045,Kim,Seoul,22.80,true,gift|rush,"{""size"":""S""}",Internal
00046,Ira,Berlin,34.05,false,rush|fragile,"{""size"":""M""}",Private
00047,Luz,Madrid,0.00,true,fragile|rush,"{""size"":""L""}",Private
CSV
cat > "order-example.json" <<'JSON'
{
  "orderId": "EXAMPLE",
  "customer": {"name": "Demo", "address": {"city": "Demo"}},
  "payment": {"amount": 0, "paid": false},
  "tags": ["placeholder"],
  "metadata": {"size": "unused"}
}
JSON
cat > "order-feed.csv" <<'CSV'
order_id,customer.name,customer.city,quantity,paid,tags,metadata
00042,Ada,Oslo,2,true,fragile|gift,"{""size"":""S""}"
00043,Noor,Lima,1,false,local,"{""size"":""M""}"
00044,Renée,Montréal,12,true,priority|local,"{""size"":""L""}"
00045,Kim,Seoul,N/A,true,gift,"{""size"":""S""}"
00046,Ira,Berlin,N/A,false,rush|fragile,"{""size"":""M""}"
00047,Luz,Madrid,10,N/A,fragile,"{""size"":""L""}"
CSV
cat > "orders-api.csv" <<'CSV'
order_id,customer.name,customer.city,quantity,total,paid,tags,metadata
00042,Ada,Oslo,2,19.95,true,fragile|gift,"{""size"":""S""}"
00043,Noor,Lima,1,9.50,false,local|rush,"{""size"":""M""}"
00044,Renée,Montréal,12,119.40,true,priority|local,"{""size"":""L""}"
00045,Kim,Seoul,4,22.80,true,gift|rush,"{""size"":""S""}"
00046,Ira,Berlin,3,34.05,false,rush|fragile,"{""size"":""M""}"
00047,Luz,Madrid,10,0.00,true,fragile|rush,"{""size"":""L""}"
CSV
```

## Match a nested API payload

1. Open `api-orders.csv`. Choose **File → Export to JSON…**. Verify six data rows, eight fields and a preview with `"00042"` and `"19.95"` as strings. If names appear as data, close the dialog, select **Format → Header → First row is header → Reopen** and try again. At a narrow width use **Preview & code** and **Edit mapping** to switch panels.
2. Choose **Match example → Open JSON file…** and select `order-example.json`. Expect six of seven fields to match. **Apply mapping** stays disabled. **Show unmatched** should focus `customer.address.city`. Choose `ship_city`. Confirm the live preview now has a nested address, numeric `amount`, boolean `paid`, a two-item `tags` list and a real object for `metadata`. Click **Back** and check that the original preview is intact.
3. Copy the contents of the example file, select **Paste JSON** and repeat the binding. Choose **Apply mapping**. Verify that `private_note` is excluded. Click a preview value to reveal its source field. Use **Check all** and expect **6 rows validated** and **1,551 bytes**.
4. Copy **TypeScript**, **Schema** and **CLI** into temporary files. Confirm the command includes the mapping and writes to stdout. Use **Save preset…** with the suggested `api-orders.quarry-json.json` name. Open **Export…**, cancel the picker, and verify that no data file appeared. Then export to `api-orders.json`. The CSV must remain unchanged.
5. Close the dialog with **Esc** if it is still open. Reopen via **Cmd/Ctrl+K**, search for **Export to JSON**, load the preset, and verify the same preview. Choose **JSON Lines** and export to `api-orders.ndjson`. Inspect the clipboard and persisted data separately.

From the fixtures directory, compare the GUI files to independent commands and the CSV itself.

```sh
quarry convert api-orders.csv --header first-row --pretty --example order-example.json \
  --bind customer.address.city=ship_city --output - > from-example.json
quarry convert api-orders.csv --header first-row --profile api-orders.quarry-json.json \
  --output - > from-preset.json
quarry convert - --header first-row --profile api-orders.quarry-json.json \
  --to ndjson --output - < api-orders.csv > from-stdin.ndjson
cmp api-orders.json from-example.json
cmp api-orders.json from-preset.json
cmp api-orders.ndjson from-stdin.ndjson
python3 - <<'PY'
import csv, json
from pathlib import Path

source = list(csv.DictReader(Path("api-orders.csv").open(encoding="utf-8")))
expected = [
    dict(orderId=r["order_id"],
         customer=dict(name=r["customer_name"], address=dict(city=r["ship_city"])),
         payment=dict(amount=float(r["amount"]), paid=r["paid"] == "true"),
         tags=r["tags"].split("|"), metadata=json.loads(r["metadata"]))
    for r in source
]
data = Path("api-orders.json").read_bytes()
lines = Path("api-orders.ndjson").read_bytes().splitlines()
assert len(data) == 1551 and len(expected) == 6
assert json.loads(data) == [json.loads(line) for line in lines] == expected
preset = Path("api-orders.quarry-json.json").read_text()
assert all(s not in preset for s in ("00042", "Oslo", "placeholder", "api-orders.csv"))
print("Verified each output key, type, value and row in both formats")
PY
```


## Replay the preset against a changed delivery

Create a second file in the same fixtures directory. This delivery moves columns, drops an unused column and adds a new `city_code`.

```sh
python3 - <<'PY'
import csv
from pathlib import Path
source = Path("api-orders.csv")
columns = ["customer_name", "city_code", "paid", "amount",
           "ship_city", "order_id", "metadata", "tags"]
with source.open(encoding="utf-8", newline="") as before, \
     open("next-week.csv", "w", encoding="utf-8", newline="") as after:
    writer = csv.DictWriter(after, columns, lineterminator="\n")
    writer.writeheader()
    for record in csv.DictReader(before):
        del record["private_note"]
        writer.writerow(dict(record, city_code="private"))
PY
```

Open `next-week.csv`, choose **Export to JSON… → Load preset…** and select `api-orders.quarry-json.json`. Inspect the positions in **Review preset columns**. Check that `city_code` is excluded and `private_note` is marked absent. **Back** must leave the original layout unchanged. Load again, click **Match by name** and check that **Copy CLI** includes `--match-headers`. Export to `next-week.json`.

```sh
# Strict matching must refuse to write a reordered file.
if quarry convert next-week.csv --header first-row --profile api-orders.quarry-json.json \
    --output strict.json 2>strict.log
then
    echo "Expected a header mismatch" >&2
    exit 1
fi
grep -q 'header mismatch' strict.log
test ! -e strict.json
# The explicit match must recreate the original export.
quarry convert next-week.csv --header first-row --profile api-orders.quarry-json.json \
  --match-headers --output - > from-next-week.json
cmp next-week.json from-next-week.json
cmp next-week.json api-orders.json
```

## Find late errors and fix the rules

1. Open `order-feed.csv` with first-row headers. Set `quantity` to **Integer** and `paid` to **Boolean** under **Fields**. Leave the sample at three rows. Those rows should be valid.
2. Choose **Check all**. Expect three invalid cells in two columns. **Issues** identifies row 4 column 4 and row 6 column 5. **Copy issues** should contain the row and column numbers without the cell contents. Export must be disabled. **Edit field** should take you to the matching rule.
3. Choose **Values**, add `N/A` as a null marker and press Enter. Check again. Expect six valid rows and 1,155 bytes. **Copy JSON** and parse the clipboard. The bad quantities in rows 4 and 5 and the bad boolean in row 6 must now be `null`.
4. Close the dialog. Select two rows and two columns in the grid and use **Export Selection to JSON…** from the context menu. Check the shape, values and field order. Apply a filter on `paid` for `true`. Reopen the exporter. The default scope must have three rows. **Whole file** must have six and warn that it ignores the filter.
5. Make a cell edit without saving. Check the value in the preview and clipboard and confirm that **CLI** explains why it cannot reproduce the edit. Close the dialog, undo the edit and verify the source is unchanged.

## Exclude columns across search results

Run the following in the fixtures folder.

```sh
python3 - <<'COLUMN'
import csv
with open("supplier.csv","w",newline="",encoding="utf8") as f:
    w=csv.writer(f)
    w.writerow(["id"]+[f"private_{i}" for i in range(1,22)]+["city"])
    for i,city in enumerate(["Lima","Oslo","Montréal","東京"],start=7):
        w.writerow([f"{i:03}"]+[i*1000+j for j in range(1,22)]+[city]+(["late"] if i==10 else []))
COLUMN
```

1. Open `supplier.csv`. Choose **Export to JSON…**. With first-row headers, the last row introduces an unnamed 24th column. Confirm the blank key error. Choose **Skip unnamed (1)**. The preview should have 23 fields. The source should still have 24 columns.
2. Open **Fields**, search for `PRIVATE_`, then choose **Exclude 21**. Verify only `id` and `city` remain, even though there were three pages of matches. Try including the matches, then exclude them again.
3. Choose **Copy JSON**, export to `supplier.json`, and compare both with this independently generated result. Check that IDs retain leading zeros, including `"007"`, and the last city is `"東京"`. The original data must remain intact.

```sh
quarry convert supplier.csv --header first-row --columns id,city --pretty --output - | cmp - supplier.json
python3 - <<'PY'
import json
with open("supplier.json", encoding="utf8") as f:
    rows = json.load(f)
cities = ["Lima", "Oslo", "Montréal", "東京"]
assert rows == [{"id": f"{n:03}", "city": city} for n, city in enumerate(cities, 7)]
PY
```

## Edit filtered keys and apply reviewed changes

1. Open `api-orders.csv` and choose **Export to JSON… → Fields → None**. Both **Copy JSON** and **Export…** must be disabled. **Check all** must still explain that a column is required. Choose **All** and confirm that both actions become available.
2. Change the JSON key for `order_id` to `legacy`, then search for `legacy`. Expect one result. Replace the key by typing `current` a character at a time. **Exclude** must count zero matches while you finish typing. Press Enter. Confirm no rows match. Clear the search and verify that `current` is still included and its first value is `"00042"`.
3. Close and reopen the dialog. Use **Suggest types…**. In a narrow tile, switch to **Preview & code** before applying. With both panels visible, select **Preview**. Apply the types. Verify **Fields** appears immediately, with `amount` as Number and `paid` as Boolean.
4. Repeat with **Match example → Paste JSON** using `{"order_id":"","amount":1,"paid":true}`. Preview the proposal and choose **Apply mapping**. Expect **Fields** with three included keys. Check all six rows and export to `api-orders-fields.json`. Leave the earlier nested export in `api-orders.json` intact. Compare the three-field export with the following command in the fixtures folder.

```sh
quarry convert api-orders.csv --header first-row --columns order_id,amount,paid \
  --type amount=number --type paid=boolean --pretty --output - | cmp - api-orders-fields.json
```

## Check binding arguments and destination filenames

In the fixtures directory, check that a key and a column can both contain `=`. A missing destination must fail before Quarry creates a file. A filename starting with a dash must work when its directory is explicit.

```sh
python3 - <<'PY'
import json, subprocess
from pathlib import Path

Path("bindings.csv").write_text("id,old=name\n007,Ada\n")
Path("bindings.json").write_text('{"account=id":"","person":""}')
base = ["quarry", "convert", "bindings.csv", "--header", "first-row"]
for args in (["--output", "--progress"], ["--check", "--save-profile", "--progress"],
             ["--bind", "person=old=name", "--check"], ["--bind-path", "account=id", "#1", "--check"]):
    result = subprocess.run(base + args, capture_output=True)
    assert result.returncode and not result.stdout, (args, result)
    assert not Path("--progress").exists()
rules = ["--example", "bindings.json", "--bind-path", "account=id", "#1", "--bind", "person=old=name"]
subprocess.run(base + rules + ["--check", "--save-profile", "./--progress"], check=True)
subprocess.run(base + ["--profile", "./--progress", "--output", "./--check"], check=True)
data = Path("--check").read_bytes()
assert json.loads(data) == [{"account=id": "007", "person": "Ada"}]
assert subprocess.check_output(base + rules + ["--progress", "--output", "-"]) == data
print("Verified literal keys, preset replay and explicit filenames")
PY
```

## Protect selected rows and example fields

Run these checks in the fixtures directory. Use the first row as headers in each file.

```sh
python3 - <<'PY'
import csv, json
from pathlib import Path

with open("selection.csv", "w", newline="") as f:
    w = csv.writer(f, lineterminator="\n")
    w.writerow(["seq", "note"])
    w.writerows((i, f"row_{i}") for i in range(1, 201))
with open("customers.csv", "w", newline="") as f:
    w = csv.writer(f, lineterminator="\n")
    w.writerow(["customer", "customer.name", "alias"])
    for i in range(1, 102):
        raw = {"name": f"name_{i}"}
        if i == 101:
            raw["privateNote"] = "EXTRA_NESTED_101"
        w.writerow([json.dumps(raw), raw["name"], f"alias_{i}"])
Path("customer-example.json").write_text('{"customer":{"name":""}}')
Path("paths.csv").write_text(".id,user..name,tags\n1,Ada,a|b\n2,Joe,b|c\n")
Path("types.csv").write_text("count,note\n7,one\n8,two\n")
PY
```

1. In `selection.csv`, right-click the first sequence number and choose **Filter Out This Value**. Expect 199 matches. Right-click the first remaining number. With the menu still open, move over the grid outside the menu and scroll down about 75 rows. Choose **Export Selection to JSON…**. Expect a message asking you to reselect the cells. The window must stay open and no larger scope may be substituted.
2. Select a visible rectangle and use **Export Selection to JSON…** again. Confirm the scope. Press Escape immediately. The first press should close the dialog and return focus to the grid. Repeat and compare **Copy JSON** with just the selected cells.
3. Open `customers.csv`. Match `customer-example.json`. Confirm the review maps `customer.name` to the name column as String. Apply, check all 101 rows and export `customers.json`. In a fresh dialog paste `{"customer":{}}` instead. Expect a JSON type and a warning about the entire cell. Back out without applying.
4. In `paths.csv`, enable nesting with `.` and choose **Repair blank or duplicate keys**. Confirm both blank parts have names and validate. Clear the nesting separator, choose **Arrays**, and verify both rows pass **Check all**. In a fresh dialog set `tags` to List, clear the separator and return to String. Match `{"tags":["sample"]}`, apply and copy. Expect lists `["a","b"]` and `["b","c"]`. Repeat with a valid custom separator and verify it is retained.
5. In `types.csv`, exclude `note` and set `count` to Auto. **Output** should show number detection checked and **Suggest types…** disabled. Confirm that the hint tells you to set an included field to String and that clicking the disabled button does nothing. Linux AT-SPI should expose the explanation as a status. Toggle detection off to enable the button. Toggle it back on and verify `note` is still excluded and still String. Return to **Output** and press Escape once. The dialog must close.

Compare the desktop export with the CLI and independent expectations. Confirm that a missing numeric header, conflicting bindings and ambiguous paths cannot silently change the result.

```sh
python3 - <<'PY'
import json, subprocess
from pathlib import Path

def run(*args, reject=False):
    p = subprocess.run(["quarry", "convert", "--header", "first-row", *args],
                       stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    if reject:
        assert p.returncode and not p.stdout, (args, p)
    else:
        assert p.returncode == 0, (args, p.stderr)
    return p.stdout

def rows(*args):
    return json.loads(run("--output", "-", *args))

base = ["customers.csv", "--example", "customer-example.json"]
expected = [{"customer": {"name": f"name_{i}"}} for i in range(1, 102)]
assert json.loads(Path("customers.json").read_bytes()) == rows(*base) == expected
assert rows(*base, "--columns", "#1,#3", "--bind", "customer.name=alias")[-1] == {"customer": {"name": "alias_101"}}
assert rows(*base, "--bind", "customer=#1")[-1]["customer"]["privateNote"] == "EXTRA_NESTED_101"
run(*base, "--bind", "customer=#1", "--bind", "customer.name=#2", "--check", reject=True)

Path("mixed.json").write_text('{"order.id":"","location":{"when":""}}')
Path("mixed.csv").write_text("order.id,delivery\n007,Friday\n")
for path in ("location.when", "location/when"):
    assert rows("mixed.csv", "--example", "mixed.json", "--bind", path + "=delivery") == [
        {"order.id": "007", "location": {"when": "Friday"}}]
Path("mixed.json").write_text('{"location.when":"","location":{"when":""}}')
run("mixed.csv", "--example", "mixed.json", "--bind", "location.when=delivery", "--output", "-", reject=True)
assert rows("mixed.csv", "--example", "mixed.json", "--bind", "location.when=order.id",
            "--bind", "location/when=delivery") == [{"location.when": "007", "location": {"when": "Friday"}}]

Path("name.json").write_text('{"name":""}')
for flags in (["--columns", "2", "--rename", "2=name"], ["--example", "name.json", "--bind", "name=2"]):
    Path("numbers.csv").write_text("2,note\nAna,NEVER_EXPORT\n")
    assert rows("numbers.csv", *flags) == [{"name": "Ana"}]
    Path("numbers.csv").write_text("display_name,note\nAna,NEVER_EXPORT\n")
    run("numbers.csv", *flags, "--check", reject=True)
    run("numbers.csv", *flags, "--output", "-", reject=True)
    assert rows("numbers.csv", "--columns", "#1") == [{"display_name": "Ana"}]
for page in (["--offset", "5"], ["--where", "count > 99", "--offset", "1"]):
    assert rows("types.csv", *page) == []
    assert rows("types.csv", *page, "--key", "count") == {}
    assert run("types.csv", *page, "--to", "ndjson", "--output", "-") == b""
for flag in ("-h", "--help"):
    assert b"Convert a delimited file" in run("missing.csv", flag)
Path("-input.csv").write_text("id,value\n1,--help\n")
assert rows("--null-value", "--help", "--", "-input.csv") == [{"id":"1","value":None}]
Path("hash.csv").write_text("#Order,#,#2\n007,A,B\n")
assert rows("hash.csv", "--columns", "#Order,#,#3") == [{"#Order":"007","#":"A","#2":"B"}]
assert rows("hash.csv", "--columns", "#2") == [{"#":"A"}]
Path("twice.json").write_text('{"a":"","b":""}')
run("hash.csv", "--example", "twice.json", "--bind", "a=#Order", "--bind", "b=#Order", "--check", reject=True)
Path("range.csv").write_text("value,doc\n1e400,[-1e999]\n")
assert rows("range.csv", "--auto-types") == [{"value":"1e400","doc":"[-1e999]"}]
for rule in ("value=number", "doc=json-raw"):
    run("range.csv", "--type", rule, "--check", reject=True)
run("hash.csv", "--pretty", "--check", "--save-profile", "hash.json")
run("hash.csv", "--profile", "hash.json", "--output", "hash.jsonl", reject=True)
assert not Path("hash.jsonl").exists()
run("hash.csv", "--profile", "hash.json", "--to", "ndjson", "--output", "hash.jsonl")
assert Path("hash.jsonl").read_bytes() == b'{"#Order":"007","#":"A","#2":"B"}\n'
print("Checked 101 records, bindings, headers, empty pages, option boundaries, number range and preset formats")
PY
```

## Check keyboard navigation and accessibility

1. Open **File → Export to JSON…**. Press Escape once before clicking in the dialog. Expect the grid to regain focus. Repeat through the command palette and the selection menu.
2. In `api-orders.csv`, choose **Fields**. Set `tags` to List and clear its separator. Verify the error names column 6. Uncheck `tags`. The error should clear and **Check all** should validate six rows with seven fields. Copy JSON and verify all six records omit `tags`.
3. In **Values**, add the null marker `X-MISSING` with Enter. Tab to its remove button and press Space. The marker disappears. Press Escape once to close the dialog. Repeat with **Skip unnamed** in `supplier.csv`. Activate the button with the keyboard, then check Escape.
4. Use the keyboard to open the exporter through the command palette. Tab to a format, select it with the keyboard and check the preview. Cancel a file picker and confirm Tab still moves inside the dialog. Escape should close an idle dialog and restore focus to the grid.
5. After cancelling a large export, wait for the job to stop. Press Escape once to confirm the dialog closes even after **Cancel job** disappears.
6. Open `supplier.csv` and choose **Fields**. Tab to **Next** and press Space. Confirm page two starts with `private_10`. Escape should close the dialog immediately. Reopen it, return to page two and use Tab and Space to move `private_10` up. Confirm it moves to the end of page one and a single Escape closes the dialog. The CSV column order must stay unchanged.
7. Open `api-orders.csv` in the smallest window the platform allows. On a tiling desktop, try a tile around 493 × 288. Switch between **Preview & code** and **Edit mapping** when available. Scroll through the settings. Verify that the footer stays visible and **Check all** validates six rows. With the default **2 spaces**, compare **Copy JSON** byte for byte with `quarry convert api-orders.csv --pretty --output -`. Select **Compact**, check all six rows again and compare the copied bytes with `quarry convert api-orders.csv --output -`. Restore the original window size.

Inspect the live macOS accessibility tree and the Linux AT-SPI tree in the test VMs. Confirm the export identifies its source, row and field counts, and any warnings about scope. Verify that field controls include the source name. With the fixtures above, check for the partial match count, the excluded new column during preset review, the invalid row and column details and the successful validation byte count. A role with no readable name is insufficient. Record audible screen reader checks separately and restore any test settings.

## Check inferred types, shapes and large files

- Open a CSV with headers `id,city`, 1,000 two-column records and a final record `01001,Lima,late`. After indexing, confirm the third column is visible and the export preview flags its blank header. Repair the keys, export the file and verify that the last JSON record contains `late`. The first 1,000 records should have a null third field.
- Open `orders-api.csv`. Choose `camelCase` and **Nest keys by separator**, then **Suggest types…**. Expect five suggestions for quantity, total, paid, tags and metadata. After applying, the nested customer should include `city`. Confirm that `orderId` remains `"00042"`. Export and compare every record, including accents and list order.
- Switch to **Keyed by ID** with `paid` as the key. Verify that repeated IDs are rejected. Set `order_id` as the key and check that there are six unique keys. Try the array shape and confirm that each row has eight values in the chosen order.
- On a large, disposable input, confirm that the desktop starts with **JSON Lines** for at least 256 MiB and more than 100 rows. Before running a full check, put a marker on the clipboard and try **Copy JSONL** on a result over 64 MiB. The marker must survive. Use **Check all** to record the exact size and confirm that the copy action is now disabled. Start writing to a fresh name, capture progress and click **Cancel job** while it is running. Verify there is no destination or leftover partial file. Repeat to completion, compare the actual size, and compare bytes against `quarry convert` with the same settings.

## Interrupt a stalled terminal

Use a disposable pseudo-terminal so the check cannot pause your shell. Leave its output unread, interrupt the conversion once and confirm that Quarry exits with an error and removes its private copy of the compressed data.

```sh
python3 - <<'PY'
import gzip, os, pty, select, signal, subprocess, tempfile, time
from pathlib import Path
with tempfile.TemporaryDirectory() as work:
    source = Path(work) / "data.csv.gz"
    scratch = Path(work) / "scratch"
    scratch.mkdir()
    source.write_bytes(gzip.compress(b"id,name\n" + b"00012,someone\n" * 160_000))
    master, slave = pty.openpty()
    with os.fdopen(master, "rb") as reader, os.fdopen(slave, "wb") as terminal:
        p = subprocess.Popen(["quarry", "convert", source, "--header", "first-row",
                              "--temp-dir", scratch, "--output", "-"],
                             stdout=terminal, stderr=subprocess.PIPE)
        try:
            assert select.select([reader], [], [], 15)[0]
            time.sleep(0.3)
            assert p.poll() is None and any(scratch.iterdir())
            p.send_signal(signal.SIGINT)
            _, error = p.communicate(timeout=5)
            assert p.returncode and (b"interrupt" in error or b"cancelled" in error), error
            assert not any(scratch.iterdir())
        finally:
            if p.poll() is None:
                p.kill()
                p.wait()
    print("Stopped on the first interrupt and removed the working copy")
PY
```

## Interrupt with a full progress stream

Fill the standard error pipe before starting the conversion. Keep both readers open and idle while the monitor tries to report progress. One interrupt must stop the command and clean up before either reader closes.

```sh
python3 - <<'PY'
import gzip, os, select, signal, subprocess, tempfile, time
from pathlib import Path
with tempfile.TemporaryDirectory() as work:
    source = Path(work) / "data.csv.gz"
    scratch = Path(work) / "scratch"
    scratch.mkdir()
    source.write_bytes(gzip.compress(b"id,name\n" + b"00042,Ada\n" * 150000))
    r, w = os.pipe()
    with os.fdopen(r, "rb"), os.fdopen(w, "wb") as sink:
        os.set_blocking(w, False)
        for chunk in (b"x" * 4096, b"x"):
            try:
                while True:
                    os.write(w, chunk)
            except BlockingIOError:
                pass
        os.set_blocking(w, True)
        p = subprocess.Popen(["quarry", "convert", source, "--header", "first-row",
                              "--temp-dir", scratch, "--progress", "--output", "-"],
                             stdout=subprocess.PIPE, stderr=sink)
        try:
            assert select.select([p.stdout], [], [], 15)[0]
            time.sleep(1.25)
            assert p.poll() is None and any(scratch.iterdir())
            p.send_signal(signal.SIGINT)
            assert p.wait(timeout=5) == 1
            assert not any(scratch.iterdir())
        finally:
            if p.poll() is None:
                p.kill()
                p.wait()
            p.stdout.close()
    print("Stopped and cleaned up with stdout and stderr both stalled")
PY
```

After every run, close only your own synthetic tabs and remove only your disposable fixtures. For runs using the verification helper, use its `cleanup --run-dir` command after success or failure.
