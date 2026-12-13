Chigosapp - a native WhatsApp client for Windows (unofficial)

Getting started
1. Extract this folder anywhere you can write to (not Program Files, and do not run it from
   inside the zip).
2. Run chigosapp.exe.
3. If Windows says "Windows protected your PC", choose "More info", then "Run anyway".
   It shows because the program is not signed.
4. Link it like WhatsApp Web: on your phone open WhatsApp > Settings > Linked devices >
   Link a device, and point the camera at the QR code on screen.

Needs 64-bit Windows 10 or 11 (not an "N" edition without the Media Feature Pack).
vcruntime140.dll and vcruntime140_1.dll are the Visual C++ runtime the program needs; keep
them next to chigosapp.exe.

Ctrl + mouse wheel, Ctrl + plus and Ctrl + minus make everything bigger or smaller;
Ctrl + 0 goes back to the normal size.

Updates: Chigosapp checks GitHub for a new version every few hours, downloads it in the
background, checks that it is signed by Chigosapp's release key and installs it when it
restarts. "Restart to update" (in the card above the chats, or on your profile page) does it
at once. Only chigosapp.exe is replaced, and the check sends nothing about you or your
account.

Your linked session and messages are kept in %LOCALAPPDATA%\Chigosapp.
To uninstall: log out (the door icon at the top of the chat list), close the window, then
delete this folder and %LOCALAPPDATA%\Chigosapp. You can also remove "Chigosapp" from
Linked devices on your phone.

Chigosapp is not made or endorsed by WhatsApp or Meta. Unofficial clients are against
WhatsApp's Terms of Service and an account that uses one can be banned. Use it at your own
risk.

Source code: https://github.com/Emanuel250YT/chigosapp
