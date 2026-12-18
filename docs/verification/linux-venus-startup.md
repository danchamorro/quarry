# Verify Quarry startup in a Linux virtual machine

Use a logged-in Wayland desktop on Apple silicon. Test an affected Ubuntu guest and a guest with a fixed Venus driver. Record the installed Quarry version, architecture, Mesa version and driver used. Keep any existing Quarry windows and unsaved work intact.

## Choose the installation

Open a fresh terminal in the graphical session with no manual driver selection. Run both assignments in the row for the installation you want to test. For a custom install, first set `prefix` to the absolute directory you passed to `--prefix`.

| Installation | Desktop entry | Executable |
| --- | --- | --- |
| Debian package | `desktop=/usr/share/applications/dev.quarry.gpui.desktop` | `candidate=/usr/bin/quarry-gpui` |
| Tarball, default install | `desktop="${XDG_DATA_HOME:-$HOME/.local/share}/applications/dev.quarry.gpui.desktop"` | `candidate="$HOME/.local/bin/quarry-gpui"` |
| Tarball, custom prefix | `desktop="$prefix/share/applications/dev.quarry.gpui.desktop"` | `candidate="$prefix/bin/quarry-gpui"` |

Check that `TryExec` in `"$desktop"` points to `"$candidate"`. Keep using this terminal for both launches so you trace the same build even if another copy is on your `PATH`.

## Launch from the desktop

1. Start with the system's default graphics settings. Launch **Quarry** from the dock or application menu. If the entry is missing or you cannot tell two installations apart, run `gio launch "$desktop"`. If the selected copy is already open, use **New Window** from its dock icon. Confirm the new process is running `"$candidate"` and the welcome screen responds.
2. Create two synthetic CSVs in a fresh directory and open them through the selected desktop entry.

   ```sh
   work=$(mktemp -d)
   printf 'id,note\n10,row_ten\n2,row_two\n' > "$work/Launch test.csv"
   cp "$work/Launch test.csv" "$work/Deuxième fichier.csv"
   gio launch "$desktop" "$work/Launch test.csv" "$work/Deuxième fichier.csv"
   ```

3. Verify both tabs, the first row and **Index complete**. Maximize and restore the window. Edit `row_ten`, apply the edit and close the window. Verify the save prompt, choose **Keep Editing** and confirm the edit remains. Close again and discard only this synthetic edit. Compare the files with `cmp "$work/Launch test.csv" "$work/Deuxième fichier.csv"`. Close the test windows, remove the two fixtures and run `rmdir "$work"`.

## Check the first frame and driver choice

Launch the selected executable directly. Close only the new window when it appears. If it hangs, capture the trace and interrupt that launch.

```sh
trace=$(mktemp)
WAYLAND_DEBUG=client VK_LOADER_DEBUG=driver,warn "$candidate" 2>"$trace"
grep -E 'get_xdg_surface|get_toplevel|attach\(wl_buffer|\.commit\(|ignored because|Using "' "$trace"
```

Find the `wl_surface` associated with the new top-level window. It must attach a non-null buffer and commit it. A PID, a surface without a buffer or an unrelated cursor update is insufficient. Keep the relevant trace lines with the screenshots, then remove the trace.

- On an affected guest such as Ubuntu with Apple Venus on Mesa 26.0.8, the loader should skip `virtio_icd.json`. Confirm that the process name remains `quarry-gpui` and that the window accepts input.
- Repeat with `DRI_PRIME=""` and then `VK_LOADER_DRIVERS_DISABLE=""` set for that command only. Empty settings must still allow the window to open.
- On fixed Mesa such as 26.3.1, verify Quarry leaves Venus available. A guest that normally selects Venus should still render with it.
- If a working manual driver selection is available, repeat with it. Verify the requested setting survives and Quarry adds no driver exclusion. Check that the desktop session settings are unchanged.
- When testing the update-link handler with a local `xdg-open` stand-in, verify it receives the user's original driver selection. An automatic `virtio_icd*` exclusion and Quarry's fallback marker must stay out of the browser environment.
