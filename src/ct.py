#!/usr/bin/python3 -P
"""TermForge ChromaTerm launcher for Linux. Leaves installed packages unchanged."""
import fcntl
import os
import re
import select
import struct
import sys
import termios


class WindowSizeIO:
    """Adapt only the legacy four-byte size request in ChromaTerm's Unix module."""
    @staticmethod
    def ioctl(fd, request, arg=0, *extra):
        if request == termios.TIOCGWINSZ and arg in ('0000', b'0000'):
            arg = bytes(struct.calcsize('@HHHH'))
        return fcntl.ioctl(fd, request, arg, *extra)

    def __getattr__(self, name):
        return getattr(fcntl, name)


# A read can end inside ESC [ 4 0 m. Highlighting the halves separately
# would insert colour codes into the sequence and print its tail as text.
PARTIAL = re.compile(rb'\x1b(?:\[[0-?]*[ -/]*|[ -/]+)?\Z')
SCREEN = re.compile(rb'\x1b\[\?(?:[0-9]+;)*(?:1049|1047|47)(?:;[0-9]+)*([hl])')


class OutputOS:
    """Keep escape sequences whole and note full-screen programs such as k9s."""
    def __init__(self):
        self.fullscreen = False
        self.tail = b''

    def read(self, fd, size):
        data = os.read(fd, size)
        if fd == 0:
            return data  # Keyboard input. A lone Escape key must pass at once.
        while data and len(data) < size + 256 and PARTIAL.search(data[-128:]):
            if not select.select([fd], [], [], 0.25)[0]:
                break
            more = os.read(fd, 256)
            if not more:
                break
            data += more
        recent = self.tail + data
        for match in SCREEN.finditer(recent):
            self.fullscreen = match[1] == b'h'
        self.tail = recent[-32:]
        return data

    def __getattr__(self, name):
        return getattr(os, name)


def main():
    try:
        from chromaterm import __main__ as ct_module
        from chromaterm.platform import unix
        from chromaterm.__main__ import main as ct_main
    except ImportError as error:
        sys.exit(f"Cannot load ChromaTerm in {sys.executable}: {error}. "
                 "Turn off ChromaTerm and open a new tab.")
    if getattr(unix, 'fcntl', None) is fcntl:
        unix.fcntl = WindowSizeIO()
    if getattr(ct_module, 'os', None) is os and hasattr(ct_module, 'Config'):
        output = ct_module.os = OutputOS()
        base = ct_module.Config

        class Config(base):
            def highlight(self, data):
                # Full-screen programs redraw fragments and use their own colours.
                return data if output.fullscreen else super().highlight(data)
        ct_module.Config = Config
    return ct_main()


if __name__ == '__main__':
    sys.exit(main())
