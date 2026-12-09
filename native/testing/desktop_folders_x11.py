#!/usr/bin/env python3
"""Run with a built pcmanfm-qt on a fresh Xvfb and private D-Bus session."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
from urllib.parse import unquote, urlsplit


def run(*args, **kwargs):
    return subprocess.run(args, check=True, text=True, capture_output=True, timeout=10, **kwargs).stdout


def wait_for(check, message):
    for _ in range(100):
        result = check()
        if result:
            return result
        time.sleep(0.05)
    raise AssertionError(message)


def worker(pcmanfm):
    home = Path(os.environ['HOME'])
    config = Path(os.environ['XDG_CONFIG_HOME'])
    desktop = home / 'Desktop'
    desktop_folder = desktop / 'Documents'
    folder = desktop_folder / 'Rock & Roll #10%'
    folder.mkdir(parents=True)
    item = folder / 'My report #1%.txt'
    item.touch()
    (config / 'user-dirs.dirs').write_text('XDG_DESKTOP_DIR="$HOME/Desktop"\n')
    profile = config / 'pcmanfm-qt/default'
    profile.mkdir(parents=True)
    (profile / 'settings.conf').write_text('[Desktop]\nDesktopShortcuts=Home, Computer, Trash, Network\n'
                                            '[Volume]\nMountOnStartup=false\nMountRemovable=false\nAutoRun=false\n')
    (profile / 'desktop-items-0.conf').write_text('[Documents]\npos=@Point(0 0)\n')
    apps = Path(os.environ['XDG_DATA_HOME']) / 'applications'
    apps.mkdir(parents=True)
    log = home / 'opened.jsonl'
    for program in ('custom-manager', 'dolphin'):
        record = home / 'bin' / program
        record.write_text('#!/usr/bin/python3\nimport json, os, sys\n'
                          'with open(os.path.join(os.environ["HOME"], "opened.jsonl"), "a") as f:\n'
                          '    print(json.dumps(sys.argv), file=f)\n')
        record.chmod(0o755)
        mimes = 'inode/directory;' + ('x-scheme-handler/trash;' if program == 'custom-manager' else '')
        (apps / (program + '.desktop')).write_text('[Desktop Entry]\nType=Application\nName=Test Manager\n'
                                                   f'Exec={record} %U\nMimeType={mimes}\n')
    (apps / 'own-handler.desktop').write_text('[Desktop Entry]\nType=Application\nName=PCManFM alias\n'
                                               f'Exec={pcmanfm} %U\nMimeType=inode/directory;\n')
    # A missing working directory makes the GIO launch itself fail synchronously.
    (apps / 'broken.desktop').write_text('[Desktop Entry]\nType=Application\nName=Broken Manager\n'
                                         f'Exec={home}/bin/custom-manager %U\nPath={home}/missing-working-directory\n'
                                         'MimeType=inode/directory;\n')
    run('update-desktop-database', str(apps))

    def associate(program):
        run('xdg-mime', 'default', program + '.desktop', 'inode/directory')
        assert run('xdg-mime', 'query', 'default', 'inode/directory').strip() == program + '.desktop'

    def opened(program, *expected, selection=False):
        line = wait_for(lambda: log.exists() and log.read_text().strip(), f'No launch for {expected}')
        log.unlink()
        argv, = [json.loads(row) for row in line.splitlines()]
        assert Path(argv[0]).name == program, argv
        arguments = argv[1:]
        if selection:
            assert arguments[:2] == ['--select', '--'], argv
            # --select with encoded file: URLs silently drops selections for names containing # or %.
            assert arguments[2:] == list(expected), argv
            return
        def normal(value):
            return unquote(urlsplit(value).path) if value.startswith('file:') else value
        assert list(map(normal, arguments)) == list(expected), argv

    def manager(method, *uris):
        run('gdbus', 'call', '--session', '--dest', 'org.freedesktop.FileManager1', '--object-path',
            '/org/freedesktop/FileManager1', '--method', 'org.freedesktop.FileManager1.' + method,
            json.dumps(uris), '')

    settings = profile / 'settings.conf'
    defaults = settings.read_text()
    # These runs have no GVfs. A PCManFM default cannot open Trash, and a user's opt-out wins over KIO.
    for handler, enabled, shown in [('own-handler', 'true', False), ('dolphin', 'false', False), ('dolphin', 'true', True)]:
        associate(handler)
        settings.write_text(defaults + f'[Behavior]\nUseTrash={enabled}\n')
        probe = subprocess.Popen([pcmanfm, '--desktop'], stdout=subprocess.DEVNULL)
        try:
            wait_for(lambda: (desktop / 'computer.desktop').is_file(), 'Desktop did not finish creating shortcuts')
            assert (desktop / 'trash-can.desktop').exists() == shown, (handler, enabled)
        finally:
            probe.terminate()
            probe.wait(timeout=5)
            (desktop / 'computer.desktop').unlink(missing_ok=True)
            (desktop / 'trash-can.desktop').unlink(missing_ok=True)
    settings.write_text(defaults)
    associate('custom-manager')
    wm = subprocess.Popen(['xfwm4', '--compositor=off'])
    wait_for(lambda: 'window id' in run('xprop', '-root', '_NET_SUPPORTING_WM_CHECK'), 'No private window manager')
    process = subprocess.Popen([pcmanfm, '--desktop'], stdout=subprocess.DEVNULL)
    try:
        run('gdbus', 'wait', '--session', '--timeout', '5', 'org.pcmanfm.PCManFM')
        wait_for(lambda: (desktop / 'computer.desktop').is_file(), 'Desktop shortcuts did not appear')
        manager('ShowFolders', folder.as_uri())
        opened('custom-manager', str(folder))
        time.sleep(0.4)  # wait for the icon view to lay out the directory
        run('xdotool', 'mousemove', '68', '42', 'click', '--repeat', '2', '--delay', '80', '1')
        opened('custom-manager', str(desktop_folder))
        run('xdotool', 'click', '2')
        opened('custom-manager', str(desktop_folder))
        manager('ShowFolders', folder.as_uri())
        opened('custom-manager', str(folder))
        manager('ShowItems', item.as_uri())
        opened('custom-manager', str(folder))
        for name, target in [('user-home', str(home)), ('computer', 'computer:///'), ('network', 'network:///'),
                             ('trash-can', 'trash:///')]:
            path = desktop / (name + '.desktop')
            wait_for(path.exists, f'Missing {name} shortcut')
            run('gio', 'launch', str(path))
            opened('custom-manager', target)
        associate('dolphin')
        for name, target in [('computer', '/'), ('network', 'remote:/'), ('trash-can', 'trash:///')]:
            run('gio', 'launch', str(desktop / (name + '.desktop')))
            opened('dolphin', target)
        manager('ShowItems', item.as_uri())
        opened('dolphin', str(item), selection=True)
        associate('own-handler')
        manager('ShowFolders', folder.as_uri())
        wait_for(lambda: 'Rock & Roll' in run('xdotool', 'search', '--onlyvisible', '--name', '.', 'getwindowname', '%@'), 'No PCManFM fallback window')
        assert not log.exists()
        associate('broken')
        failure = home / 'Launch failed'
        failure.mkdir()
        manager('ShowFolders', failure.as_uri())
        wait_for(lambda: 'Launch failed' in run('xdotool', 'search', '--onlyvisible', '--name', '.', 'getwindowname', '%@'),
                 'A failed manager launch did not fall back to PCManFM')
        run(pcmanfm, '--desktop-pref', 'advanced')
        wait_for(lambda: 'Desktop Preferences' in run('xdotool', 'search', '--onlyvisible', '--name', '.', 'getwindowname', '%@'), 'No Desktop Preferences window')
    finally:
        process.terminate()
        process.wait(timeout=5)
        wm.terminate()
        wm.wait(timeout=5)


def main():
    binary = Path(sys.argv[1]).resolve(strict=True)
    if len(sys.argv) == 3 and sys.argv[2] == '--worker':
        if os.environ.get('DORO_FOLDER_TEST_HOME') != os.environ.get('HOME'):
            raise SystemExit('Run the test without --worker to allocate a private desktop')
        worker(str(binary))
        return
    with tempfile.TemporaryDirectory(prefix='doro-folders-') as name:
        home = Path(name)
        (home / 'bin').mkdir()
        # The stock pcmanfm-qt CLI on PATH forwards desktop shortcuts to the patched instance.
        env = dict(HOME=name, DORO_FOLDER_TEST_HOME=name, PATH=f'{home}/bin:/usr/bin:/bin', LANG='C.UTF-8', XDG_CURRENT_DESKTOP='LXQt',
                   XDG_SESSION_TYPE='x11', QT_QPA_PLATFORM='xcb', LIBGL_ALWAYS_SOFTWARE='1',
                   DBUS_SYSTEM_BUS_ADDRESS=f'unix:path={home}/no-system-bus', NO_AT_BRIDGE='1', QT_NO_XDG_DESKTOP_PORTAL='1', GIO_USE_VFS='local')
        mesa = Path('/usr/share/glvnd/egl_vendor.d/50_mesa.json')
        if mesa.is_file():
            env['__EGL_VENDOR_LIBRARY_FILENAMES'] = str(mesa)
        for key in ('CONFIG_HOME', 'DATA_HOME', 'CACHE_HOME', 'STATE_HOME', 'RUNTIME_DIR'):
            directory = home / key
            directory.mkdir(mode=0o700)
            env['XDG_' + key] = str(directory)
        subprocess.run(['xvfb-run', '-a', '-s', '-screen 0 1024x768x24 -nolisten tcp', 'dbus-run-session', '--',
                        sys.executable, str(Path(__file__).resolve()), str(binary), '--worker'], env=env,
                       check=True, timeout=55)
    print('Desktop clicks, folder shortcuts, FileManager1, selection, fallback and desktop preferences passed')


if __name__ == '__main__':
    main()
