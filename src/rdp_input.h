#pragma once
#include <stdint.h>

// GTK on Linux reports evdev keycodes plus eight. Bit 8 marks an E0 prefix.
// Send physical keys so the selected Windows layout handles AltGr and dead keys.
static unsigned tf_scan(unsigned code)
{
    if (code < 9 || code > 255) return 0;
    unsigned key = code - 8;
    if (key <= 83 || (key >= 85 && key <= 88)) return key;
    switch (key) {
        case 96: return 0x11c; // keypad Enter
        case 97: return 0x11d;
        case 98: return 0x135;
        case 99: return 0x137;
        case 100: return 0x138;
        case 102: return 0x147;
        case 103: return 0x148;
        case 104: return 0x149;
        case 105: return 0x14b;
        case 106: return 0x14d;
        case 107: return 0x14f;
        case 108: return 0x150;
        case 109: return 0x151;
        case 110: return 0x152;
        case 111: return 0x153;
        case 125: return 0x15b;
        case 126: return 0x15c;
        case 127: return 0x15d;
        default: return 0;
    }
}

static int tf_dimensions(unsigned w, unsigned h)
{
    return w >= 200 && w <= 3840 && h >= 200 && h <= 2160;
}
