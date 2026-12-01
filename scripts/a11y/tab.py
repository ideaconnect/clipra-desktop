"""Walks one Clipra screen with the keyboard, as a screen reader user does (orca-pass.sh).

    tab.py <walk file> <buttons to press first, "A|B"> <most Tab presses>

Presses the named buttons through AT-SPI (their English names, translated with the .po file in
$PO), then presses Tab (XTest) until the focus comes back to
where it started, writing what has the focus after each key with the time, so match.py can pair
it with what Orca said. On the export cover filmstrip it also presses Right, Right and End; with
SELECT=1 it presses Space on the first timeline clip and goes round once more (the inspector).
"""
import ctypes
import datetime
import os
import sys
import time

import pyatspi

TAB, SPACE, RIGHT, END = 0xFF09, 0x20, 0xFF53, 0xFF57
# The export screen's cover filmstrip.
COVER = "The project's frames: click one to make it the cover"

x11 = ctypes.CDLL('libX11.so.6')
xtst = ctypes.CDLL('libXtst.so.6')
x11.XOpenDisplay.restype = ctypes.c_void_p
x11.XOpenDisplay.argtypes = [ctypes.c_char_p]
x11.XKeysymToKeycode.argtypes = [ctypes.c_void_p, ctypes.c_ulong]
x11.XFlush.argtypes = [ctypes.c_void_p]
x11.XDefaultRootWindow.restype = ctypes.c_ulong
x11.XDefaultRootWindow.argtypes = [ctypes.c_void_p]
x11.XQueryTree.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.POINTER(ctypes.c_ulong),
                           ctypes.POINTER(ctypes.c_ulong),
                           ctypes.POINTER(ctypes.POINTER(ctypes.c_ulong)),
                           ctypes.POINTER(ctypes.c_uint)]
x11.XSetInputFocus.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_int, ctypes.c_ulong]


class WindowAttributes(ctypes.Structure):
    _fields_ = [(n, ctypes.c_int) for n in ('x', 'y', 'width', 'height', 'border_width', 'depth')] \
        + [('visual', ctypes.c_void_p), ('root', ctypes.c_ulong)] \
        + [(n, ctypes.c_int) for n in ('class_', 'bit_gravity', 'win_gravity', 'backing_store')] \
        + [('backing_planes', ctypes.c_ulong), ('backing_pixel', ctypes.c_ulong),
           ('save_under', ctypes.c_int), ('colormap', ctypes.c_ulong),
           ('map_installed', ctypes.c_int), ('map_state', ctypes.c_int)] \
        + [(n, ctypes.c_long) for n in ('all_event_masks', 'your_event_mask',
                                        'do_not_propagate_mask')] \
        + [('override_redirect', ctypes.c_int), ('screen', ctypes.c_void_p)]


x11.XGetWindowAttributes.argtypes = [ctypes.c_void_p, ctypes.c_ulong,
                                     ctypes.POINTER(WindowAttributes)]
IS_VIEWABLE = 2
xtst.XTestFakeKeyEvent.argtypes = [ctypes.c_void_p, ctypes.c_uint, ctypes.c_int, ctypes.c_ulong]
dpy = x11.XOpenDisplay(None)


def key(keysym):
    code = x11.XKeysymToKeycode(dpy, keysym)
    xtst.XTestFakeKeyEvent(dpy, code, 1, 0)
    xtst.XTestFakeKeyEvent(dpy, code, 0, 0)
    x11.XFlush(dpy)


def now():
    return datetime.datetime.now().strftime('%H:%M:%S.%f')


def translations(po):
    """msgid to msgstr of the entries of `po` without a context (the button names)."""
    entries, msgctxt, msgid, field = {}, None, None, None
    for line in open(po, encoding='utf-8'):
        line = line.strip()
        if line.startswith('msgctxt '):
            msgctxt, field = line[8:].strip('"'), 'ctxt'
        elif line.startswith('msgid '):
            msgid, field = line[6:].strip('"'), 'id'
        elif line.startswith('msgstr ') and msgid:
            if msgctxt is None:
                entries[msgid] = line[7:].strip('"')
            msgctxt, msgid, field = None, None, None
    return entries


def find_button(node, name):
    try:
        if node.name == name and node.getRoleName() in ('button', 'push button'):
            return node
        for i in range(node.childCount):
            found = find_button(node.getChildAtIndex(i), name)
            if found is not None:
                return found
    except Exception:
        pass
    return None


def focused(node):
    try:
        if node.getState().contains(pyatspi.STATE_FOCUSED):
            return node
        for i in range(node.childCount):
            found = focused(node.getChildAtIndex(i))
            if found is not None:
                return found
    except Exception:
        pass
    return None


def main():
    out = open(sys.argv[1], 'w')
    app, deadline = None, time.time() + 40
    while app is None and time.time() < deadline:
        app = next((a for a in pyatspi.Registry.getDesktop(0)
                    if a is not None and a.name and 'clipra' in a.name.lower()), None)
        time.sleep(1)
    if app is None:
        print('NO APP', file=out)
        sys.exit(1)
    time.sleep(4)
    names = translations(os.environ['PO']) if os.environ.get('PO') else {}
    for name in [names.get(p) or p for p in sys.argv[2].split('|') if p]:
        button = find_button(app, name)
        print('pressing', repr(name), 'found' if button else 'NOT FOUND', file=out)
        if button is not None:
            button.queryAction().doAction(0)
            time.sleep(3)

    # No window manager runs on the rootful Xwayland: give the window the keyboard.
    root = x11.XDefaultRootWindow(dpy)
    parent, kids, n = ctypes.c_ulong(), ctypes.POINTER(ctypes.c_ulong)(), ctypes.c_uint()
    x11.XQueryTree(dpy, root, ctypes.byref(parent), ctypes.byref(parent), ctypes.byref(kids),
                   ctypes.byref(n))
    for i in range(n.value):
        attributes = WindowAttributes()
        x11.XGetWindowAttributes(dpy, kids[i], ctypes.byref(attributes))
        if attributes.map_state == IS_VIEWABLE:
            x11.XSetInputFocus(dpy, kids[i], 2, 0)  # RevertToParent
    x11.XFlush(dpy)
    time.sleep(1)

    select = os.environ.get('SELECT') == '1'
    first, wraps, acted = None, 0, False
    for i in range(int(sys.argv[3])):
        stamp = now()
        key(TAB)
        time.sleep(0.8)
        f = focused(app)
        role, name = (f.getRoleName(), f.name) if f is not None else ('none', '')
        print(f'FOCUS {stamp}\t{role}\t{name}', file=out)
        out.flush()
        if first is None:
            first = (role, name)
        elif (role, name) == first:
            wraps += 1
            if wraps >= (2 if select else 1):
                break
        if role == 'slider' and name == names.get(COVER, COVER) and not acted:
            acted = True
            for k, label in ((RIGHT, 'Right'), (RIGHT, 'Right'), (END, 'End')):
                stamp = now()
                key(k)
                time.sleep(1.2)
                print(f'FOCUS {stamp}\tkey\t{label}', file=out)
        if select and role == 'list item' and not acted:
            acted = True
            stamp = now()
            key(SPACE)
            time.sleep(1.5)
            print(f'FOCUS {stamp}\tkey\tSpace on {name}', file=out)
    print(f'END {now()}', file=out)


main()
