# Verify Quarry startup in a Linux virtual machine

Use a logged-in Wayland desktop on Apple silicon. Test an affected Ubuntu guest and a guest with a fixed Venus driver. Record the installed Quarry version, architecture, Mesa version and driver used. Keep any existing Quarry windows and unsaved work intact.

## Launch from the desktop

1. Start with the system's default graphics settings. Check that the session has no Vulkan driver override. Launch **Quarry** from the dock or application menu. If another copy is already open, use **New Window** from the dock. Confirm the new process is running the candidate binary and the welcome screen responds.
2. Create two synthetic CSVs in a fresh directory. On GNOME with the Debian package, run the following in a terminal in the graphical session. For a different installation, use its own desktop entry.

   ```sh
   work=$(mktemp -d)
   printf 'id,note\n10,row_ten\n2,row_two\n' > "$work/Launch test.csv"
   cp "$work/Launch test.csv" "$work/Deuxième fichier.csv"
   gio launch /usr/share/applications/dev.quarry.gpui.desktop \
     "$work/Launch test.csv" "$work/Deuxième fichier.csv"
   ```

3. Verify both tabs, the first row and **Index complete**. Maximize and restore the window. Edit `row_ten`, apply the edit and close the window. Verify the save prompt, choose **Keep Editing** and confirm the edit remains. Close again and discard only this synthetic edit. Compare the files with `cmp "$work/Launch test.csv" "$work/Deuxième fichier.csv"`. Close the test windows, remove the two fixtures and run `rmdir "$work"`.

## Check the first frame and driver choice

Use the packaged executable directly for a second launch. Run this in a fresh terminal with no manual driver selection. Close only the new window when it appears. If it hangs, capture the trace and interrupt that launch.

```sh
trace=$(mktemp)
WAYLAND_DEBUG=client VK_LOADER_DEBUG=driver,warn /usr/bin/quarry-gpui 2>"$trace"
grep -E 'get_xdg_surface|get_toplevel|attach\(wl_buffer|\.commit\(|ignored because|Using "' "$trace"
```

Find the `wl_surface` associated with the new top-level window. It must attach a non-null buffer and commit it. A PID, a surface without a buffer or an unrelated cursor update is insufficient. Keep the relevant trace lines with the screenshots, then remove the trace.

- On an affected guest such as Ubuntu with Apple Venus on Mesa 26.0.8, the loader should skip `virtio_icd.json`. Confirm that the process name remains `quarry-gpui` and that the window accepts input.
- Repeat with `DRI_PRIME=""` and then `VK_LOADER_DRIVERS_DISABLE=""` set for that command only. Empty settings must still allow the window to open.
- On fixed Mesa such as 26.3.1, verify Quarry leaves Venus available. A guest that normally selects Venus should still render with it.
- If a working manual driver selection is available, repeat with it. Verify the requested setting survives and Quarry adds no driver exclusion. Check that the desktop session settings are unchanged.
- When testing the update-link handler with a local `xdg-open` stand-in, verify it receives the user's original driver selection. An automatic `virtio_icd*` exclusion and Quarry's fallback marker must stay out of the browser environment.
