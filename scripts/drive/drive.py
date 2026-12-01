"""Drives Clipra on the rootful Xwayland :77 of scripts/drive/session.sh: the accessibility tree
for named controls (AT-SPI), XTest for the pointer and keys, ImageMagick for screenshots.

    drive.py tree [substring]          the accessible tree: role, name, box, states
    drive.py press <name> [index]      does the default action of the named control
    drive.py click x y [n] [button]    clicks (n times) at window coordinates
    drive.py ctrlclick x y | shiftclick x y
    drive.py drag x1 y1 x2 y2 [steps]  drags with the left button
    drive.py move x y
    drive.py scroll x y clicks         positive scrolls down
    drive.py key combo...              e.g. ctrl+s Tab space Return
    drive.py type text                 letters missing from the layout too (Polish)
    drive.py focus                     gives the windows the keyboard (no window manager)
    drive.py windows                   the viewable windows, biggest first
    drive.py size w h [index]          moves a window to 0,0 and resizes it
    drive.py shot file [x y w h]       screenshot (cropped)
"""
import ctypes
import subprocess
import sys
import time

x11 = ctypes.CDLL('libX11.so.6')
xtst = ctypes.CDLL('libXtst.so.6')
x11.XOpenDisplay.restype = ctypes.c_void_p
x11.XOpenDisplay.argtypes = [ctypes.c_char_p]
x11.XKeysymToKeycode.argtypes = [ctypes.c_void_p, ctypes.c_ulong]
x11.XKeysymToKeycode.restype = ctypes.c_ubyte
x11.XStringToKeysym.argtypes = [ctypes.c_char_p]
x11.XStringToKeysym.restype = ctypes.c_ulong
x11.XkbKeycodeToKeysym.argtypes = [ctypes.c_void_p, ctypes.c_ubyte, ctypes.c_int, ctypes.c_int]
x11.XkbKeycodeToKeysym.restype = ctypes.c_ulong
x11.XFlush.argtypes = [ctypes.c_void_p]
x11.XSync.argtypes = [ctypes.c_void_p, ctypes.c_int]
x11.XDefaultRootWindow.restype = ctypes.c_ulong
x11.XDefaultRootWindow.argtypes = [ctypes.c_void_p]
x11.XQueryTree.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.POINTER(ctypes.c_ulong),
                           ctypes.POINTER(ctypes.c_ulong),
                           ctypes.POINTER(ctypes.POINTER(ctypes.c_ulong)),
                           ctypes.POINTER(ctypes.c_uint)]
x11.XSetInputFocus.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_int, ctypes.c_ulong]
x11.XChangeKeyboardMapping.argtypes = [ctypes.c_void_p, ctypes.c_int, ctypes.c_int,
                                         ctypes.POINTER(ctypes.c_ulong), ctypes.c_int]
x11.XResizeWindow.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_uint, ctypes.c_uint]
x11.XMoveWindow.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_int, ctypes.c_int]
x11.XRaiseWindow.argtypes = [ctypes.c_void_p, ctypes.c_ulong]
xtst.XTestFakeKeyEvent.argtypes = [ctypes.c_void_p, ctypes.c_uint, ctypes.c_int, ctypes.c_ulong]
xtst.XTestFakeButtonEvent.argtypes = [ctypes.c_void_p, ctypes.c_uint, ctypes.c_int, ctypes.c_ulong]
xtst.XTestFakeMotionEvent.argtypes = [ctypes.c_void_p, ctypes.c_int, ctypes.c_int, ctypes.c_int,
                                      ctypes.c_ulong]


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
dpy = x11.XOpenDisplay(None)
if not dpy:
    sys.exit('no display (source env.sh)')


def windows():
    """The viewable top-level windows, biggest first."""
    root = x11.XDefaultRootWindow(dpy)
    parent, kids, n = ctypes.c_ulong(), ctypes.POINTER(ctypes.c_ulong)(), ctypes.c_uint()
    x11.XQueryTree(dpy, root, ctypes.byref(parent), ctypes.byref(parent), ctypes.byref(kids),
                   ctypes.byref(n))
    found = []
    for i in range(n.value):
        a = WindowAttributes()
        x11.XGetWindowAttributes(dpy, kids[i], ctypes.byref(a))
        if a.map_state == 2:
            found.append((a.width * a.height, kids[i], a.x, a.y, a.width, a.height))
    return sorted(found, reverse=True)


def focus():
    for _, w, *_ in windows():
        x11.XSetInputFocus(dpy, w, 2, 0)
    x11.XFlush(dpy)


def move(x, y):
    xtst.XTestFakeMotionEvent(dpy, -1, int(x), int(y), 0)
    x11.XFlush(dpy)


def button(b, down):
    xtst.XTestFakeButtonEvent(dpy, b, 1 if down else 0, 0)
    x11.XFlush(dpy)


def click(x, y, n=1, b=1):
    move(x, y)
    time.sleep(0.08)
    for _ in range(n):
        button(b, True)
        time.sleep(0.04)
        button(b, False)
        time.sleep(0.06)


def drag(x1, y1, x2, y2, steps=20):
    move(x1, y1)
    time.sleep(0.1)
    button(1, True)
    time.sleep(0.15)
    for i in range(1, steps + 1):
        move(x1 + (x2 - x1) * i / steps, y1 + (y2 - y1) * i / steps)
        time.sleep(0.03)
    time.sleep(0.15)
    button(1, False)


def keysym(name):
    s = x11.XStringToKeysym(name.encode())
    if not s:
        sys.exit(f'unknown key {name}')
    return s


def tap(syms):
    codes = [x11.XKeysymToKeycode(dpy, s) for s in syms]
    for c in codes:
        xtst.XTestFakeKeyEvent(dpy, c, 1, 0)
        x11.XFlush(dpy)
        time.sleep(0.02)
    for c in reversed(codes):
        xtst.XTestFakeKeyEvent(dpy, c, 0, 0)
        x11.XFlush(dpy)
        time.sleep(0.02)


MODS = {'ctrl': 'Control_L', 'shift': 'Shift_L', 'alt': 'Alt_L', 'super': 'Super_L'}


def key(combo):
    parts = combo.split('+')
    tap([keysym(MODS.get(p, p)) for p in parts])


def type_text(text):
    shift = keysym('Shift_L')
    for ch in text:
        if ch == '\n':
            tap([keysym('Return')])
            continue
        sym = ord(ch) if ord(ch) < 0x100 else 0x01000000 + ord(ch)
        code = x11.XKeysymToKeycode(dpy, sym)
        if code == 0:
            # Not on the keyboard (Polish letters on a US layout): put it on a spare key.
            spare = 254
            keysyms = (ctypes.c_ulong * 2)(sym, sym)
            x11.XChangeKeyboardMapping(dpy, spare, 2, keysyms, 1)
            x11.XSync(dpy, 0)
            time.sleep(0.05)
            xtst.XTestFakeKeyEvent(dpy, spare, 1, 0)
            xtst.XTestFakeKeyEvent(dpy, spare, 0, 0)
            x11.XSync(dpy, 0)
            time.sleep(0.05)
            continue
        plain = x11.XkbKeycodeToKeysym(dpy, code, 0, 0)
        tap([shift, sym] if plain != sym else [sym])
        time.sleep(0.01)


def app():
    import pyatspi
    for attempt in range(10):
        for a in pyatspi.Registry.getDesktop(0):
            if a is not None and a.name and 'clipra' in a.name.lower():
                return a
        # The KDE session turns accessibility off as it starts, and an app joins only when it
        # is turned on: off, then on again.
        for value in ('false', 'true'):
            subprocess.run(['dbus-send', '--session', '--print-reply', '--dest=org.a11y.Bus',
                            '/org/a11y/bus', 'org.freedesktop.DBus.Properties.Set',
                            'string:org.a11y.Status', 'string:IsEnabled',
                            f'variant:boolean:{value}'], stdout=subprocess.DEVNULL)
        time.sleep(2)
    sys.exit('no Clipra on the accessibility bus')


def walk(node, depth=0):
    try:
        yield depth, node
        for i in range(node.childCount):
            yield from walk(node.getChildAtIndex(i), depth + 1)
    except Exception:
        return


def describe(node):
    import pyatspi
    try:
        box = node.queryComponent().getExtents(pyatspi.DESKTOP_COORDS)
        where = f'{box.x},{box.y} {box.width}x{box.height}'
    except Exception:
        where = '?'
    states = node.getState()
    flags = [n for n, s in (('focused', pyatspi.STATE_FOCUSED), ('selected', pyatspi.STATE_SELECTED),
                            ('checked', pyatspi.STATE_CHECKED), ('pressed', pyatspi.STATE_PRESSED),
                            ('expanded', pyatspi.STATE_EXPANDED))
             if states.contains(s)]
    if not states.contains(pyatspi.STATE_ENABLED):
        flags.append('disabled')
    value = ''
    try:
        v = node.queryValue()
        value = f' value={v.currentValue:g}'
    except Exception:
        pass
    text = ''
    try:
        t = node.queryText()
        content = t.getText(0, -1)
        if content and content != node.name:
            text = f' text={content!r}'
    except Exception:
        pass
    desc = f' desc={node.description!r}' if node.description else ''
    return f'[{node.getRoleName()}] {node.name!r}{desc}{value}{text} @{where} {" ".join(flags)}'


def tree(sub=None):
    for depth, node in walk(app()):
        try:
            line = describe(node)
        except Exception:
            continue
        if sub is None or sub.lower() in line.lower():
            print('  ' * depth + line)


def press(name, index=0):
    matches = [n for _, n in walk(app()) if n.name == name]
    if len(matches) <= index:
        matches = [n for _, n in walk(app()) if n.name and name.lower() in n.name.lower()]
    if len(matches) <= index:
        sys.exit(f'no control named {name!r}')
    node = matches[index]
    try:
        node.queryAction().doAction(0)
        print('pressed', describe(node))
    except NotImplementedError:
        import pyatspi
        box = node.queryComponent().getExtents(pyatspi.DESKTOP_COORDS)
        click(box.x + box.width / 2, box.y + box.height / 2)
        print('clicked', describe(node))


def shot(path, crop=None):
    tmp = path + '.full.png'
    subprocess.run(['import', '-window', 'root', '-display', ':77', tmp], check=True)
    args = ['magick', tmp]
    if crop:
        x, y, w, h = crop
        args += ['-crop', f'{w}x{h}+{x}+{y}', '+repage']
    subprocess.run(args + [path], check=True)
    subprocess.run(['rm', '-f', tmp])
    print(path)


def main():
    cmd, args = sys.argv[1], sys.argv[2:]
    if cmd == 'tree':
        tree(args[0] if args else None)
    elif cmd == 'press':
        press(args[0], int(args[1]) if len(args) > 1 else 0)
    elif cmd == 'click':
        click(float(args[0]), float(args[1]), int(args[2]) if len(args) > 2 else 1,
              int(args[3]) if len(args) > 3 else 1)
    elif cmd in ('ctrlclick', 'shiftclick'):
        mod = x11.XKeysymToKeycode(dpy, keysym('Control_L' if cmd == 'ctrlclick' else 'Shift_L'))
        xtst.XTestFakeKeyEvent(dpy, mod, 1, 0)
        x11.XFlush(dpy)
        click(float(args[0]), float(args[1]))
        xtst.XTestFakeKeyEvent(dpy, mod, 0, 0)
        x11.XFlush(dpy)
    elif cmd == 'drag':
        drag(*map(float, args[:4]), int(args[4]) if len(args) > 4 else 20)
    elif cmd == 'move':
        move(float(args[0]), float(args[1]))
    elif cmd == 'scroll':
        move(float(args[0]), float(args[1]))
        n = int(args[2])
        for _ in range(abs(n)):
            button(5 if n > 0 else 4, True)
            button(5 if n > 0 else 4, False)
            time.sleep(0.05)
    elif cmd == 'key':
        for combo in args:
            key(combo)
            time.sleep(0.1)
    elif cmd == 'type':
        type_text(' '.join(args))
    elif cmd == 'focus':
        focus()
    elif cmd == 'size':
        index = int(args[2]) if len(args) > 2 else 0
        for _, w, *_ in windows()[index:index + 1]:
            x11.XMoveWindow(dpy, w, 0, 0)
            x11.XResizeWindow(dpy, w, int(args[0]), int(args[1]))
        x11.XFlush(dpy)
    elif cmd == 'windows':
        for w in windows():
            print(w[1:])
    elif cmd == 'shot':
        shot(args[0], tuple(map(int, args[1:5])) if len(args) >= 5 else None)
    else:
        sys.exit(__doc__)


main()
