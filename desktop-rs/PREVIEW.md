# Utterleaf for Windows (preview)

Dictation that runs on your PC. Utterleaf does not upload your voice or text.

Two limits: Microsoft's ONNX Runtime has usage telemetry on by default on
Windows (model, hardware, timing and error details), and dictated text passes
through the clipboard, so clipboard history or sync can keep a copy if on.
Needs Windows 10 or 11 on an Intel or AMD 64-bit PC, and a microphone.

## Start

1. Extract the whole ZIP to a folder.
2. Run `utterleaf-rs.exe`. The preview is not signed, so Windows may show
   "Windows protected your PC": choose **More info**, then **Run anyway**.
3. Look for the leaf icon near the clock (it may be under the `^` arrow) and
   wait until its tooltip says the model is ready.

## Dictate

Click into any text box, **hold Ctrl+Win**, speak, and let go. The text appears
where your cursor is. A quick tap locks recording; tap again to finish.
Apps running as administrator do not accept the text; use Copy last dictation.

Right-click the icon for Settings (shortcut, microphone, model) and
**Live typing while speaking**, which types words before you let go.

## Good to know

- Keep the cursor in place until the text has appeared.
- If it did not land, choose **Copy last dictation** in the tray menu within two
  minutes.
- To quit, right-click the icon. To remove it, quit and delete the folder.
  Preferences are kept in `%APPDATA%\Utterleaf`.
- Without a `models` folder beside the app, download a model from Settings.
