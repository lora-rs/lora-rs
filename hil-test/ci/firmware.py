"""Copy only known board images from PR artifacts, never archive paths or permissions."""

import os
import stat
import sys
import zipfile
from pathlib import Path

IMAGES = {"wl55-join", "wl55-nvm", "l072-join", "lr1110-join", "e5-join", "wio-join"}
XTENSA = {"lr2021-join", "lr2021-join.bin"}


def unpack(archive, destination, xtensa=None):
    destination.mkdir(mode=0o700)
    copy_images(archive, destination, IMAGES)
    if xtensa:
        copy_images(xtensa, destination, XTENSA)


def copy_images(archive, destination, expected):
    with zipfile.ZipFile(archive) as z:
        if len(z.infolist()) != len(expected) or set(z.namelist()) != expected:
            raise ValueError("Unexpected firmware inventory")
        for entry in z.infolist():
            if stat.S_ISLNK(entry.external_attr >> 16) or not 52 <= entry.file_size <= 32 * 1024**2:
                raise ValueError("Invalid firmware entry")
            data = z.read(entry)
            if entry.filename == "lr2021-join.bin":
                # ESP image magic, ESP32-S3 chip ID and factory partition limit.
                if data[0] != 0xe9 or data[12:14] != b"\x09\x00" or len(data) > 0x600000:
                    raise ValueError("Expected an ESP32-S3 factory app")
            else:
                # ELF32 little endian, executable, with the board's machine ID.
                machine = 94 if entry.filename == "lr2021-join" else 40
                if data[:6] != b"\x7fELF\x01\x01" or data[16:20] != bytes([2, 0, machine, 0]):
                    raise ValueError("Unexpected firmware ELF")
            (destination / entry.filename).write_bytes(data)


if __name__ == "__main__":
    unpack(sys.argv[1], Path(os.environ["HIL_IMAGES"]), *sys.argv[2:])
