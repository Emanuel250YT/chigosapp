Chigosapp - a native WhatsApp client (unofficial), Linux build

Getting started
1. Extract this folder anywhere and run ./chigosapp
2. Link it like WhatsApp Web: on your phone open WhatsApp > Settings > Linked devices >
   Link a device, and point the camera at the QR code on screen.

To have it in your applications menu, edit the Exec line of chigosapp.desktop to the full path
of the chigosapp program, then copy the files:
    cp chigosapp.desktop ~/.local/share/applications/
    cp chigosapp.png ~/.local/share/icons/hicolor/256x256/apps/

Needs a 64-bit (x86_64) Linux with glibc 2.35 or newer (Ubuntu 22.04, Debian 12, Fedora 36 and
later), a Wayland or X11 desktop with OpenGL, and ALSA's library (libasound2; PipeWire and
PulseAudio provide it too).

Camera, screen sharing, video in calls and the in-app video and PDF players need Windows: on
Linux, calls are voice only and videos and PDFs open in another app. The notification-area icon
shows on X11 desktops whose panel shows StatusNotifierItem icons; elsewhere closing the window
quits. This build does not update itself: new versions are on
https://github.com/Emanuel250YT/chigosapp/releases

Your linked session and messages are kept in ~/.local/share/chigosapp (or $XDG_DATA_HOME).
To uninstall: log out (the door icon at the top of the chat list), quit, then delete this
folder and that one. You can also remove "Chigosapp" from Linked devices on your phone.

Chigosapp is not made or endorsed by WhatsApp or Meta. Unofficial clients are against
WhatsApp's Terms of Service; use it at your own risk.
