<p align="center"><img src="docs/assets/voidglass-touch-lockup.svg" width="440" alt="Voidglass Touch"></p>

# A touch deck for Star Citizen

Check shields, watch fuel and change flight modes from a tablet, phone or second screen. Voidglass Touch runs on your gaming PC. The deck opens in a browser without Stream Deck hardware or software.

**[Windows zip in Releases](https://github.com/voidglass-dev/voidglass-touch/releases)** · [Setup guide](packaging/README-FIRST.txt) · [Support and privacy](#support-and-privacy)

**Free · Non-commercial · Star Citizen only · Trusted home network only · Unsupported**

This project is unofficial and independent. It is neither endorsed nor supported by Roberts Space Industries or Cloud Imperium Games.

<a href="docs/assets/profiles.png"><picture>
  <source media="(max-width: 560px)" srcset="docs/assets/compact.png">
  <img src="docs/assets/profiles.png" alt="Profile picker showing layouts including Mobile, Neo and Plus XL with key and dial counts">
</picture></a>

## Before you start

Use 64-bit Windows 10 or later, Star Citizen with telemetry and a modern browser on the same trusted network. **Traffic is unencrypted. Never forward port 8642 or use public Wi-Fi.** Paired devices can see game data and send actions.

The app has no account, analytics or cloud service of its own. A telemetry passphrase you enter is saved in **plain text** on your PC.

## Connect your deck

1. In **Releases → Assets**, choose `VoidglassTouch-windows.zip`. Skip the source archives. If the zip is missing, no Windows build is available. In PowerShell in your download folder, run `Get-FileHash .\VoidglassTouch-windows.zip -Algorithm SHA256`. Compare the result with the release notes. Stop on a mismatch. A match alone can’t prove safety.
2. Extract everything to a new folder. Double-click **voidglass-touch.exe**. Keep the console open. Allow firewall access on **Private networks only**. The programs are unsigned. If Windows or Firefox blocks them, [check the warning](packaging/README-FIRST.txt). Leave Defender on.
3. The PC browser should pair automatically. Otherwise open the latest **This PC** link in the console. Select **Telemetry → Demo data** to practise without controlling the game.
4. Choose **Pair device** on the PC. Scan the QR code with your other device. Codes work once for 10 minutes. Keep codes, links and QR images private.
5. In the game’s **Options → Comms, FOIP, VR & Head Tracking**, [enable Game Telemetry and Game Telemetry Actions](https://developers.robertsspaceindustries.com/resources/streamdeck/options/). Normal play needs no `user.cfg` change. Select **Live game data** on the PC. First launch defaults to live. Later launches remember the mode.

## Using the deck

Tap keys or drag dial strips sideways. Hold dangerous controls continuously for about 1.5 seconds. Release early to cancel. **Stop pressing if you see STALE.** Grey values can be old while commands still work.

**On the PC**, use **Edit layout** and wait for **Saved**. **Reset layout** clears layout and per-key edits but keeps shared settings and theme. **App settings** includes the game connection and theme.

**On a paired screen**, tap the profile name to change layouts. **App settings** affects only that device. If it still locks, adjust Auto-Lock or screen timeout temporarily.

[![Device settings showing dial speed, dial buttons and the screen lock warning](docs/assets/device-settings.png)](docs/assets/device-settings.png)

## Support and privacy

Provided as is. [GitHub Issues](https://github.com/voidglass-dev/voidglass-touch/issues) is the only support, privacy and security contact. Reports are public. There’s no private support or guarantee of a reply, fix or timeline. Don’t send fork reports to RSI or CIG.

Include the version, Windows version, device, browser and safe steps. Remove names, addresses and codes from logs. Never post personal data, credentials, pairing details, settings files or exploit details.

**Revoke devices** signs everyone out and replaces the code. Press **Ctrl+C** in the console to stop. Removing the program leaves PC settings and any typed passphrase in `%LOCALAPPDATA%\VoidglassTouch\`. Delete that folder and clear site data in each browser separately.

Based on StarDeck. This fork adds a browser deck, local pairing and layout editing. [Licence](LICENSE) · [Notices](NOTICE) · [Artwork](tools/sc-icons/LICENSE.md) · [Trademarks](TRADEMARKS.md) · [Third-party licences](THIRD_PARTY_LICENSES.md) · [Full texts](THIRD_PARTY_NOTICES.txt)
