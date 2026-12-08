// SPDX-License-Identifier: GPL-2.0-or-later
#include "private_x11.hpp"
#include <QElapsedTimer>
#include <QFileInfo>
#include <QHash>
#include <QThread>
#include <xcb/xcb.h>
#include <xcb/xfixes.h>
#include <csignal>
#include <cstring>
#include <memory>
#include <unistd.h>

namespace {
using doro_test::require;
template <class T> auto reply(T *ptr) { return std::unique_ptr<T, decltype(&std::free)>(ptr, std::free); }

struct Screen {
    std::unique_ptr<xcb_connection_t, decltype(&xcb_disconnect)> connection{xcb_connect(nullptr, nullptr),
                                                                            xcb_disconnect};
    xcb_connection_t *c = connection.get();
    xcb_window_t root{};
    xcb_atom_t compositor{};
    int selectionEvent{};

    xcb_atom_t atom(const QByteArray &name) {
        auto a =
            reply(xcb_intern_atom_reply(c, xcb_intern_atom(c, false, name.size(), name.constData()), nullptr));
        require(bool(a), "Private X atom unavailable");
        return a->atom;
    }
    Screen() {
        require(xcb_connection_has_error(c) == 0, "Private X server unavailable");
        root = xcb_setup_roots_iterator(xcb_get_setup(c)).data->root;
        compositor = atom("_NET_WM_CM_S0"); // private_x11.hpp creates exactly one screen.
        const auto *ext = xcb_get_extension_data(c, &xcb_xfixes_id);
        auto version = reply(xcb_xfixes_query_version_reply(c, xcb_xfixes_query_version(c, 2, 0), nullptr));
        require(ext && ext->present && version && version->major_version >= 2,
                "XFixes selection monitoring unavailable");
        selectionEvent = ext->first_event + XCB_XFIXES_SELECTION_NOTIFY;
        auto error = reply(
            xcb_request_check(c, xcb_xfixes_select_selection_input_checked(
                                     c, root, compositor, XCB_XFIXES_SELECTION_EVENT_MASK_SET_SELECTION_OWNER)));
        require(!error, "Cannot subscribe to private compositor selection");
        noCompositor();
    }
    void noCompositor() {
        auto owner = reply(xcb_get_selection_owner_reply(c, xcb_get_selection_owner(c, compositor), nullptr));
        require(owner && owner->owner == XCB_NONE, "A compositor owns the private X screen");
        while (auto event = reply(xcb_poll_for_event(c))) {
            if ((event->response_type & 0x7f) == selectionEvent) {
                auto *change = reinterpret_cast<xcb_xfixes_selection_notify_event_t *>(event.get());
                require(change->selection != compositor || change->owner == XCB_NONE,
                        "A compositor acquired the screen during startup");
            }
        }
    }
    QByteArray property(xcb_window_t w, xcb_atom_t key, xcb_atom_t type) {
        auto r = reply(xcb_get_property_reply(c, xcb_get_property(c, false, w, key, type, 0, 4096), nullptr));
        return r && r->type == type ? QByteArray(static_cast<char *>(xcb_get_property_value(r.get())),
                                                 xcb_get_property_value_length(r.get()))
                                    : QByteArray();
    }
    QList<uint32_t> words(xcb_window_t w, xcb_atom_t key, xcb_atom_t type) {
        const auto data = property(w, key, type);
        QList<uint32_t> result(data.size() / 4);
        if (!result.isEmpty())
            std::memcpy(result.data(), data.constData(), size_t(result.size()) * 4);
        return result;
    }
    bool xfwm4() {
        const auto check = atom("_NET_SUPPORTING_WM_CHECK");
        const auto wm = words(root, check, XCB_ATOM_WINDOW).value(0);
        return wm && words(wm, check, XCB_ATOM_WINDOW).value(0) == wm &&
               property(wm, atom("_NET_WM_NAME"), atom("UTF8_STRING")).toLower() == "xfwm4";
    }
    bool mapped(xcb_window_t w) {
        auto attr = reply(xcb_get_window_attributes_reply(c, xcb_get_window_attributes(c, w), nullptr));
        return attr && attr->map_state == XCB_MAP_STATE_VIEWABLE;
    }
    bool visible(pid_t pid, const QByteArray &type, bool start = false) {
        const auto clients = words(root, atom("_NET_CLIENT_LIST"), XCB_ATOM_WINDOW);
        const auto expectedType = atom(type), types = atom("_NET_WM_WINDOW_TYPE"), owner = atom("_NET_WM_PID");
        for (auto w : clients) {
            if (pid > 0 && words(w, owner, XCB_ATOM_CARDINAL).value(0) == uint32_t(pid) &&
                words(w, types, XCB_ATOM_ATOM).contains(expectedType) && mapped(w) &&
                (!start ||
                 property(w, XCB_ATOM_WM_CLASS, XCB_ATOM_STRING).split('\0').contains("doroshell-start")))
                return true;
        }
        return false;
    }
};
QByteArray proc(pid_t pid, const QString &name) {
    QFile f("/proc/" + QString::number(pid) + "/" + name);
    return f.open(QIODevice::ReadOnly) ? f.readAll() : QByteArray();
}
QHash<QString, pid_t> residents(const QString &bin) {
    QHash<QString, pid_t> found;
    const QByteArray profile = QFile::encodeName(QDir::home().filePath(".config/doroshell/panel.conf"));
    for (const auto &id : QDir("/proc").entryList(QDir::Dirs | QDir::NoDotAndDotDot)) {
        bool ok;
        const int pid = id.toInt(&ok);
        if (!ok || pid < 2)
            continue;
        const QFileInfo exe(QFileInfo("/proc/" + id + "/exe").symLinkTarget());
        const auto name = exe.fileName();
        if (exe.absolutePath() != bin ||
            !QStringList{"lxqt-panel", "pcmanfm-qt", "doroshell-start"}.contains(name))
            continue;
        if (!proc(pid, "environ").split('\0').contains("DISPLAY=" + qgetenv("DISPLAY")))
            continue;
        const auto args = proc(pid, "cmdline").split('\0');
        if ((name == "lxqt-panel" && args.contains("--config") && args.contains(profile)) ||
            (name == "pcmanfm-qt" && args.contains("--desktop") && args.contains("--profile=lxqt")) ||
            (name == "doroshell-start" && args.contains("--background")))
            found.insert(name, pid);
    }
    return found;
}
void exercise(const QString &bin, bool stale) {
    const auto home = QDir::homePath();
    require(QDir(home).dirName().startsWith("doroshell-private-native-") && !qgetenv("DISPLAY").isEmpty() &&
                qgetenv("DISPLAY") == qgetenv("DOROSHELL_TEST_DISPLAY") &&
                qgetenv("XDG_CONFIG_HOME") == QFile::encodeName(home + "/.config"),
            "A private session is required");
    qputenv("XDG_CURRENT_DESKTOP", "LXQt");
    qputenv("QT_QPA_PLATFORM", "xcb");
    qputenv("XDG_CONFIG_DIRS", "/etc/xdg");
    QProcess stage;
    auto staging = QProcessEnvironment::systemEnvironment();
    staging.insert("DBUS_SESSION_BUS_ADDRESS", "unix:path=/dev/null");
    stage.setProcessEnvironment(staging);
    stage.setProcessChannelMode(QProcess::ForwardedChannels);
    stage.start(bin + "/doroshell-core", {"--apply"});
    require(stage.waitForFinished(20000) && stage.exitStatus() == QProcess::NormalExit && stage.exitCode() == 0,
            "Core staging failed");
    // The private session runs the actual staged entries and the distribution shortcut daemon.
    const auto defaults = home + "/session-defaults";
    const auto shortcuts = QStringLiteral("/autostart/lxqt-globalkeyshortcuts.desktop");
    require(QDir().mkpath(defaults + "/autostart") && QFile::copy("/etc/xdg" + shortcuts, defaults + shortcuts),
            "Missing the LXQt global shortcuts autostart");
    qputenv("XDG_CONFIG_DIRS", QFile::encodeName(defaults));

    Screen screen;
    // A previous user session can flush its cached value after the offline installation.
    if (stale)
        require(QProcess::execute("xfconf-query", {"-c", "xfwm4", "-p", "/general/use_compositing", "-n", "-t",
                                                   "bool", "-s", "true"}) == 0,
                "Could not seed stale compositor preference");
    // Create the choice with the real display helper, then restore Xvfb's original
    // resource property so only an actual LXQt login can republish the saved DPI.
    const auto resource = screen.property(screen.root, XCB_ATOM_RESOURCE_MANAGER, XCB_ATOM_STRING);
    require(!resource.contains("Xft.dpi:\t120") &&
                QProcess::execute(bin + "/doroshell-display", {"scale", "125"}) == 0,
            "Could not save a private 125% UI scale");
    xcb_change_property(screen.c, XCB_PROP_MODE_REPLACE, screen.root, XCB_ATOM_RESOURCE_MANAGER, XCB_ATOM_STRING,
                        8, resource.size(), resource.constData());
    require(screen.property(screen.root, XCB_ATOM_RESOURCE_MANAGER, XCB_ATOM_STRING) == resource,
            "Could not reset the private pre-login X resource");
    doro_test::Child session;
    session.setChildProcessModifier([] { ::setsid(); });
    session.setProcessChannelMode(QProcess::ForwardedChannels);
    session.start("/usr/bin/lxqt-session", QStringList{});
    require(session.waitForStarted(), "Private LXQt session failed to start");
    struct Cleanup {
        pid_t group;
        ~Cleanup() {
            if (group > 1)
                ::kill(-group, SIGTERM);
        }
    } cleanup{pid_t(session.processId())};

    QElapsedTimer time;
    time.start();
    QHash<QString, pid_t> running, stable;
    qint64 since = -1;
    while (time.elapsed() < 20000) {
        screen.noCompositor();
        running = residents(bin);
        if (screen.xfwm4() && running.size() == 3 &&
            screen.visible(running.value("lxqt-panel"), "_NET_WM_WINDOW_TYPE_DOCK") &&
            screen.visible(running.value("pcmanfm-qt"), "_NET_WM_WINDOW_TYPE_DESKTOP")) {
            if (stable != running) {
                since = time.elapsed();
                stable = running;
            }
            if (time.elapsed() - since >= 3000)
                break;
        } else {
            since = -1;
            stable.clear();
        }
        require(!session.waitForFinished(100), "Private LXQt session exited early");
    }
    if (since < 0 || time.elapsed() - since < 3000) {
        qWarning() << "Xfwm4:" << screen.xfwm4() << "residents:" << running
                   << "panel dock:" << screen.visible(running.value("lxqt-panel"), "_NET_WM_WINDOW_TYPE_DOCK")
                   << "desktop window:"
                   << screen.visible(running.value("pcmanfm-qt"), "_NET_WM_WINDOW_TYPE_DESKTOP");
        throw std::runtime_error("The private LXQt login did not reach a stable desktop");
    }
    QProcess query;
    query.start("xfconf-query", {"-c", "xfwm4", "-p", "/general/use_compositing"});
    require(query.waitForFinished(3000) && query.exitCode() == 0 &&
                query.readAllStandardOutput().trimmed() == "false",
            "XFConf did not retain the disabled compositor");
    require(screen.property(screen.root, XCB_ATOM_RESOURCE_MANAGER, XCB_ATOM_STRING)
                .split('\n')
                .contains("Xft.dpi:\t120"),
            "The display login entry did not restore the saved 125% scale");
    const auto menuVisible = [&] {
        return screen.visible(running.value("doroshell-start"), "_NET_WM_WINDOW_TYPE_UTILITY", true);
    };
    require(!menuVisible(), "Start unexpectedly opened at login");
    for (bool show : {true, false}) {
        require(QProcess::execute("xdotool", {"key", show ? "alt+F1" : "Escape"}) == 0,
                "Private key injection failed");
        QElapsedTimer t;
        t.start();
        while (menuVisible() != show && t.elapsed() < 5000) {
            screen.noCompositor();
            QThread::msleep(30);
        }
        require(menuVisible() == show,
                show ? "Alt+F1 did not show the resident Start menu" : "Escape did not dismiss Start");
    }
    screen.noCompositor();
}
} // namespace
int main(int argc, char **argv) {
    QCoreApplication app(argc, argv);
    try {
        const auto args = app.arguments();
        if (args.size() == 4 && args[1] == "--worker")
            exercise(QFileInfo(args[2]).canonicalFilePath(), args[3] == "stale");
        else if (args.size() == 3) {
            for (const auto &mode : {QStringLiteral("fresh"), QStringLiteral("stale")})
                doro_test::isolated(args[1], {args[2], mode}, "1024x768x24");
        } else
            return 2;
        return 0;
    } catch (const std::exception &e) {
        std::fprintf(stderr, "%s\n", e.what());
        return 1;
    }
}
