# Utterleaf Rust preview for Windows x64

1. Extract the whole ZIP to a folder and run `utterleaf-rs.exe`.
2. Right-click the leaf-and-waveform icon in the Windows notification area to
   open Settings. If no speech model is installed, download one from Settings.
3. Hold the shortcut shown in Settings to dictate, then release it to finish.
   The default is Ctrl+Win. Enable Live typing while speaking in the tray menu
   to insert confirmed words before release.

Keep the caret in place while dictating. Final cleanup keeps the shared prefix
and replaces the rest. If a correction starts near the beginning of a long
take, most of the text can visibly retype. If delivery fails, use Copy last
dictation from the tray menu within two minutes.

Speech recognition runs locally. This portable preview is unsigned. Exit any
running Utterleaf instance before switching builds.
