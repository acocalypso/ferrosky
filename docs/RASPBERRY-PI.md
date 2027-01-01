# Ferrosky on the Raspberry Pi

This guide starts with an empty memory card and ends with Ferrosky in the browser of your tablet or laptop. You need no Linux
knowledge, and no screen or keyboard on the Pi. Allow about an hour, best at home and in daylight.

[Deutsche Fassung](RASPBERRY-PI.de.md) · Other computers: [Install Ferrosky](INSTALL.md)

[1. What you need](#1-what-you-need) · [2. Write the card](#2-write-the-operating-system-to-the-card) ·
[3. Connect](#3-start-the-pi-and-connect-from-your-pc) · [4. Install](#4-install-ferrosky) ·
[5. Open](#5-open-ferrosky) · [6. Hotspot](#6-in-the-field-without-wi-fi-the-hotspot) · [7. Devices](#7-connect-your-devices) ·
[8. Switch off](#8-switch-off-and-update) · [Problems](#when-something-does-not-work)

## 1. What you need

| Part | Recommendation |
|---|---|
| Raspberry Pi | At least a **Pi 4 with 4 GB** of memory. If you buy a new one: a **Pi 5 with 8 GB** |
| Power supply | The official one: 27 W for the Pi 5, 15 W for the Pi 4. Weak power supplies are a common reason for cameras that drop out |
| Storage | A microSD card of 64 GB or more from a known brand. For many pictures an SSD is better |
| Case | One with a heat sink or a fan |
| Card reader | To write the card on your PC or Mac |
| Network cable | Not required, but it helps when the Wi-Fi does not work at once |

At the telescope the power mostly comes from 12 volts. Then you need a converter to 5 volts USB-C that delivers enough all the time:
5 A for the Pi 5, 3 A for the Pi 4. A cooled camera and the mount get no power from the Pi, they need a supply of their own.

The Pi 4 forgets the time when it is switched off. The Pi 5 can keep it with a small battery that is sold as an accessory. You
do not need one: Ferrosky notices a wrong clock and takes the time from your tablet if you agree.

## 2. Write the operating system to the card

1. On your PC or Mac, download the **Raspberry Pi Imager** from
   [raspberrypi.com/software](https://www.raspberrypi.com/software/) and install it.
2. Put the card into the reader and open the Imager. It leads you through the following pages, **Next** takes you to the next one.
   Everything on the card is erased.
3. **Device:** choose your Pi, for example Raspberry Pi 5.
4. **OS:** choose **Raspberry Pi OS (other)** and in it **Raspberry Pi OS Lite (64-bit)**. Lite has no desktop, which you do not need
   here. Do not take the 32-bit version or one that is called Legacy.
5. **Storage:** choose your card. Check the size, so that you do not pick the wrong one.
6. **Customisation:** these answers save you the screen and the keyboard later.

   | Page | What to enter |
   |---|---|
   | Hostname | `ferrosky` |
   | Localisation | Your capital city, for example London. Time zone and keyboard follow from it. Do not skip this: without a country the Wi-Fi of the Pi stays off |
   | User | A name in small letters, for example `astro`, and a password. **Write both down** |
   | Wi-Fi | Name and password of your Wi-Fi at home |
   | SSH | Switch on **Enable SSH** and choose **Use password authentication** |

   SSH is how you will give the Pi commands from your PC.
7. **Writing:** start it and confirm that the card is erased. This takes a few minutes. Then you can remove the card.

The names of the pages differ a little between versions of the Imager, the answers are the same.

## 3. Start the Pi and connect from your PC

1. Put the card into the Pi and plug in the power supply.
2. Wait about five minutes the first time. The Pi sets itself up and restarts while it does.
3. Open a window for commands on your PC. Windows: open the start menu, type `Terminal` and open it (on Windows 10 it is called
   `PowerShell`). Mac: **Applications > Utilities > Terminal**.
4. Type this line and press Enter. Use the user name from step 2 in place of `astro`:

   ```sh
   ssh astro@ferrosky.local
   ```

5. The first time, your PC asks whether you trust the other computer. Type `yes` and press Enter.
6. Enter the password. **You see nothing while you type**, not even stars. That is normal. Press Enter.

When the line shows something like `astro@ferrosky:~ $`, you are on the Pi. Enter all further commands in this window.

Copying works as usual. To paste, click with the right mouse button in the Windows terminal, or press `Cmd+V` on a Mac.

## 4. Install Ferrosky

1. Bring the Pi up to date. This can take ten minutes:

   ```sh
   sudo apt update && sudo apt full-upgrade -y
   ```

   If it asks for a password, it is the one you just used.

2. On your PC, open the [download page](https://github.com/acocalypso/ferrosky/releases). The newest version is at the top, for example
   0.2.60. Put it into the first line, and enter the lines one after the other:

   ```sh
   V=0.2.60
   wget https://github.com/acocalypso/ferrosky/releases/download/v$V/ferrosky_${V}_arm64.deb
   sudo apt install -y ./ferrosky_${V}_arm64.deb
   ```

   Two questions appear in a blue window. Answer the first, whether you want to operate Ferrosky in a browser, with **Yes**. The
   second is whether AI programs may connect. If in doubt, answer **No**. Choose with the arrow keys and confirm with Enter.

3. Start the setup:

   ```sh
   sudo ferrosky setup
   ```

   It asks one thing after the other:

   | Question | Answer |
   |---|---|
   | Start Ferrosky now and with the computer? | Yes |
   | Operate it in a browser? | Yes |
   | Password | Make one up with at least 8 characters. Your tablet and your PC sign in with it |
   | AI programs? | As you like, if in doubt No |
   | Devices through INDI? | Yes, if you want to control a mount, a focuser or other accessories. Then you choose the drivers, for example `indi-eqmod` for HEQ5 and EQ6 |
   | Open its own Wi-Fi when there is no known one? | Yes, if you also image away from your Wi-Fi at home. See [Hotspot](#6-in-the-field-without-wi-fi-the-hotspot) |

   At the end the window shows the address of Ferrosky and a QR code.

You can start the setup again at any time and answer differently. You may close the window on your PC now. Ferrosky keeps running on the
Pi and starts together with it from now on.

## 5. Open Ferrosky

Your tablet, phone or PC has to be in the same network as the Pi.

- **iPad, iPhone, any browser:** scan the QR code, or open `http://ferrosky.local:7420`. Sign in with the password from the setup. On the
  iPad, **Share > Add to Home Screen** makes an icon for it.
- **Android:** the browser works the same way. The download page also has an app (`.apk`).
- **PC or Mac with the desktop app:** [install Ferrosky](INSTALL.md) there too, open it and choose **Find a computer and sign in**.

You can change devices and close the browser. A running sequence continues on the Pi.

Type the `http://` as well. Some browsers try `https://` otherwise, and Ferrosky does not answer there.

## 6. In the field without Wi-Fi: the hotspot

From version 0.2.60 on, the Pi can open a Wi-Fi network of its own. After a start it looks for your Wi-Fi or a network cable for about half
a minute. When it finds neither, it opens the hotspot. So the Pi is in your Wi-Fi at home and has its own in the field.

**Set it up**, if you have not done so in `ferrosky setup`:

```sh
sudo ferrosky-hotspot on
```

You choose a password, and it shows you the name and the address. Write them down or take a photo.

**Connect in the field:**

1. Switch the Pi on and wait about two minutes.
2. In the Wi-Fi settings of your tablet, choose the network `Ferrosky-…` and enter the hotspot password.
3. Your tablet says that there is no internet connection. That is right, stay connected.
4. Open `http://10.42.0.1:7420` in the browser.
5. If Ferrosky says that the clock is wrong, take the time from your device. With a wrong time the telescope misses its targets.

More commands:

| Command | What it does |
|---|---|
| `sudo ferrosky-hotspot on --always` | The hotspot opens after every start, at home too |
| `sudo ferrosky-hotspot start` | Open it now. If you are connected over Wi-Fi, that connection ends |
| `sudo ferrosky-hotspot stop` | Close it and go back to the known Wi-Fi |
| `sudo ferrosky-hotspot off` | Remove the hotspot |
| `ferrosky-hotspot status` | Shows whether it is open. With `sudo` in front also the password |

Once open, the hotspot stays open until the next start or until `stop`, so your connection does not change in the middle of the night.
While it is open, the Pi has no internet over Wi-Fi. So download the star catalogue for plate solving at home first.

**Add another Wi-Fi**, for example in the garden or at your club:

```sh
sudo nmcli --ask device wifi connect "name of the Wi-Fi"
```

## 7. Connect your devices

Connect the camera, mount and focuser to the Pi by USB, best to the blue ports. If there are not enough, use a USB hub with its own power
supply.

Then open the page **Equipment** in Ferrosky. The [guide for your first night](HANDSON.md) continues from there: enter your site, connect
the devices, download the star catalogue. You can also practise there with simulated devices, without a telescope.

If a device is not found, **Device not found?** on the same page shows what is missing. ASCOM drivers run on Windows only. On the Pi,
devices run through INDI, through the libraries of the camera makers, or through Alpaca in the network.

### Where the pictures are

- **On a USB stick or USB disk:** answer the question about USB drives in `sudo ferrosky setup` with yes, or enter `sudo ferrosky-usb on`
  later. While a drive is attached, Ferrosky saves the pictures on it in the folder `Ferrosky`. Without a drive they go to the memory card.
  Before you pull the drive out, shut the Pi down or enter `sudo ferrosky-usb eject`.
- **On the memory card:** you find them in the folder `Ferrosky` in your home directory. Fetch them from your PC with a program such as
  WinSCP or FileZilla: protocol SFTP, address `ferrosky.local`, user and password as in step 3.

Enter another folder under **Settings > Saving images**. If it cannot be reached at some point, the pictures go to the drive or the memory
card, and Ferrosky tells you.

## 8. Switch off and update

**Switch off:** do not just pull the plug, that can damage the memory card. End the session in Ferrosky, then choose
**Shut down computer** at the bottom of the page **System** in the browser. In the desktop app the button is under **Settings > Restart and shut down**. Over
SSH it is `sudo poweroff`.

Wait until the green light stops blinking before you cut the power.

**Update:** Ferrosky tells you about new versions. In the browser they are under **System > Updates**. You update the other programs on the Pi with
`sudo apt update && sudo apt full-upgrade -y`, best not right before a clear night.

## When something does not work

| Problem | Solution |
|---|---|
| `ferrosky.local` is not found | Wait a few more minutes. If that does not help, look for the computer `ferrosky` in the pages of your router and use its address, for example `ssh astro@192.168.178.50` and `http://192.168.178.50:7420` |
| The router does not show the Pi either | Mostly the name or the password of the Wi-Fi is wrong. Connect the Pi to the router with a cable, or write the card again |
| `Permission denied` with `ssh` | The user name or the password is wrong. They are the ones from the Imager, not those of your PC |
| `REMOTE HOST IDENTIFICATION HAS CHANGED` | This comes after writing the card again. Type `ssh-keygen -R ferrosky.local` on your PC and connect again |
| `404 Not Found` during the download | There is no such version. Compare `V=` with the download page |
| `syntax error near unexpected token` with a `.deb` file | Such a file is installed, not started: `sudo apt install ./ferrosky_${V}_arm64.deb` |
| `does not match system (arm64)`, or `amd64` in the name of the file | That is the package for PCs. Take the one with `arm64` |
| `dpkg --print-architecture` shows `armhf` | The card has a 32-bit system. Write it again with Raspberry Pi OS Lite (64-bit) |
| `certificate is not yet valid`, or plugins cannot be downloaded | The clock of the Pi is wrong, `date` shows it. With internet it sets itself after the start |
| The browser shows no page | Is there `http://` in front and `:7420` at the end? If so, `sudo ferrosky setup --status` on the Pi shows whether the web interface is on |
| Password of Ferrosky forgotten | `sudo ferrosky password` on the Pi sets a new one |
| The hotspot does not appear | Wait two minutes. With a cable to the router it stays off. `journalctl -u ferrosky-hotspot` shows the reason |
| `ferrosky-hotspot: command not found` | Your version is older than 0.2.60. Update Ferrosky |
| The camera drops out | Check the power supply and the USB cable, and give the camera a blue port on the Pi itself |

If you are stuck, ask in the forum or on [GitHub](https://github.com/acocalypso/ferrosky/issues). The model of the Pi, the version of
Ferrosky and the exact text of the message help.
