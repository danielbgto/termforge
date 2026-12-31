#!/usr/bin/python3 -P
"""TermForge ChromaTerm launcher for Linux. Leaves installed packages unchanged."""
import fcntl
import os
import re
import select
import struct
import sys
import termios
import time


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


# Output that erases a part of the screen or moves up. Colours do not count.
REDRAW = re.compile(rb'\x1b\[[0-?]*[ -/]*[JKAFHfdLMPX]')


class Together:
    """Write an erased progress line and its new text at the same time.

    ChromaTerm holds back the end of the output, because it may continue. The
    line would stay empty for that time, and always with many updates per second.
    """
    LIMIT = 0.016

    def __init__(self, stdout, read_ready):
        self.stdout = stdout
        self.wait = read_ready
        self.buffer = self
        self.data = bytearray()
        self.since = None
        self.more = False

    def write(self, data):
        self.data += data
        return len(data)

    def flush(self):
        pass  # read_ready knows if more text follows.

    def release(self):
        self.since = None
        if self.data:
            self.stdout.buffer.write(self.data)
            self.data.clear()
        self.stdout.flush()

    def read_ready(self, *fds, timeout=None):
        more, self.more = self.more, False
        if more and timeout is None:
            # ChromaTerm still holds text back and more output has arrived.
            ready = self.wait(*fds, timeout=0)
            if ready:
                return ready
        if timeout is None or len(self.data) > 65536 or not REDRAW.search(self.data):
            self.release()
            return self.wait(*fds, timeout=timeout)
        now = time.monotonic()
        if self.since is None:
            self.since = now
        left = self.LIMIT - (now - self.since)
        # An empty result makes ChromaTerm print the rest.
        ready = self.wait(*fds, timeout=min(timeout, left)) if left > 0 else []
        self.more = bool(ready)
        return ready

    def __getattr__(self, name):
        return getattr(self.stdout, name)


class OutputSys:
    """The sys module with another stdout, only for ChromaTerm's main module."""
    def __init__(self, stdout):
        self.stdout = stdout

    def __getattr__(self, name):
        return getattr(sys, name)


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
    # It looks at the working directory four times per second. Nobody here needs that.
    if callable(getattr(unix, 'create_cwd_watcher', None)):
        unix.create_cwd_watcher = lambda pid: None
    if getattr(ct_module, 'os', None) is os and hasattr(ct_module, 'Config'):
        output = ct_module.os = OutputOS()
        base = ct_module.Config

        class Config(base):
            def highlight(self, data):
                # Full-screen programs redraw fragments and use their own colours.
                return data if output.fullscreen else super().highlight(data)
        ct_module.Config = Config
    if getattr(ct_module, 'sys', None) is sys and callable(getattr(ct_module, 'read_ready', None)):
        screen = Together(sys.stdout, ct_module.read_ready)
        ct_module.sys = OutputSys(screen)
        ct_module.read_ready = screen.read_ready
        try:
            return ct_main()
        finally:
            screen.release()
    return ct_main()


if __name__ == '__main__':
    sys.exit(main())
