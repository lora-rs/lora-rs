"""Copy only the six board images from a PR artifact, never archive paths or permissions."""

import os
import stat
import sys
import zipfile
from pathlib import Path

IMAGES = {"wl55-join", "wl55-nvm", "l072-join", "lr1110-join", "e5-join", "wio-join"}


def unpack(archive, destination):
    destination.mkdir(mode=0o700)
    with zipfile.ZipFile(archive) as z:
        if len(z.infolist()) != len(IMAGES) or set(z.namelist()) != IMAGES:
            raise ValueError("Unexpected firmware inventory")
        for entry in z.infolist():
            if stat.S_ISLNK(entry.external_attr >> 16) or not 52 <= entry.file_size <= 32 * 1024**2:
                raise ValueError("Invalid firmware entry")
            data = z.read(entry)
            # ELF32, little endian, executable, ARM. These files are input
            # for probe-rs only. They are never run on the host.
            if data[:6] != b"\x7fELF\x01\x01" or data[16:20] != b"\x02\x00\x28\x00":
                raise ValueError("Expected an ARM ELF executable")
            (destination / entry.filename).write_bytes(data)


if __name__ == "__main__":
    unpack(sys.argv[1], Path(os.environ["HIL_IMAGES"]))
