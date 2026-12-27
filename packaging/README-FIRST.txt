Voidglass Touch for Windows
===========================

Voidglass Touch is a free, unofficial port/fork of StarDeck. It puts
StarDeck's live Star Citizen keys and dials in a browser on a tablet,
phone or second monitor, instead of Elgato Stream Deck hardware.

It is unsupported and provided as is. It is neither endorsed nor
supported by Roberts Space Industries or Cloud Imperium Games.

Before you start
----------------
You need:
- 64-bit Windows 10 or later on your gaming PC
- Star Citizen
- a tablet, phone or second screen on the same trusted home network

Only use Voidglass Touch on your trusted home network. Never use it
on public Wi-Fi and never forward port 8642 from your router.
Paired screens can see game data and send actions, so only pair
screens you control.

Start and pair
--------------
1. Extract the whole zip to a new folder.
   Double-click voidglass-touch.exe.
   Keep the console window open while you play.
   If Windows Firewall asks, allow Private networks only.

2. The deck should open in your PC browser automatically.
   Choose Pair device, then scan the QR code with your tablet or
   phone. The deck will open on that screen.

   Pairing codes work once and expire after 10 minutes. Keep codes,
   links and QR images private.

3. To practise safely, choose Telemetry > Demo data on the PC.

4. For live data, open Star Citizen and go to:
   Options > Comms, FOIP, VR & Head Tracking
   Turn on Game Telemetry and Game Telemetry Actions.
   Then choose Live game data in Voidglass Touch.

   Normal play needs no user.cfg changes.
   More detail:
   https://developers.robertsspaceindustries.com/resources/streamdeck/options/

Using the deck
--------------
- Tap keys. Drag dial strips sideways.
- Dangerous controls need a deliberate press-and-hold for about
  1.5 seconds. Let go early to cancel.
- If values look grey or show STALE, stop pressing. The values may
  be old even though commands can still work.
- On the PC, Edit layout changes keys and actions. Wait for Saved.
  Reset layout clears layout and per-key edits, but keeps shared
  settings and theme.
- Your tablet or phone may turn its screen off after a short time.
  If that happens while you fly, set its screen timeout (sometimes
  called Auto-Lock) to a longer time, or to Never, in that device's
  display settings. You can change it back afterwards.
- Revoke devices signs out every paired screen and replaces the code.
- Press Ctrl+C in the console window to stop Voidglass Touch.
- Use a fresh folder for each new version. Do not mix old and new
  files.

Downloads and warnings
----------------------
Only download Voidglass Touch from this project's GitHub Releases page:
https://github.com/voidglass-dev/voidglass-touch/releases

The programs are unsigned, so your browser or Windows may warn you.
If you want to check the download, compare its SHA-256 with the
release notes. In PowerShell, in your download folder, run:

  Get-FileHash .\VoidglassTouch-windows.zip -Algorithm SHA256

If the hash does not match, do not run the file.

Your data
---------
Voidglass Touch has no account, analytics or cloud service.
Settings are stored on your PC in:

  %LOCALAPPDATA%\VoidglassTouch\

A telemetry passphrase you type in is saved there in plain text.
To remove everything, stop Voidglass Touch, delete that folder, and
clear site data for Voidglass Touch in each browser you used.

Help and reports
----------------
Voidglass Touch is free and unsupported. There is no guarantee of a
reply, fix or timeline.

GitHub Issues is the only support, privacy and security contact:
https://github.com/voidglass-dev/voidglass-touch/issues

Issues are public. Never post personal data, credentials, pairing
codes or links, settings files, or exploit details. Include your
Voidglass Touch version, Windows version, device, browser and safe
steps to reproduce the problem. Do not send Voidglass Touch reports
to RSI or CIG.

Licence
-------
See LICENSE, LICENSES, NOTICE, TRADEMARKS.md and
THIRD_PARTY_LICENSES.md in the download.
