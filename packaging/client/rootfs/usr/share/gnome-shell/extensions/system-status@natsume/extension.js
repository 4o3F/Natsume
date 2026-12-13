import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import GObject from 'gi://GObject';
import Pango from 'gi://Pango';
import St from 'gi://St';

import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as MessageTray from 'resource:///org/gnome/shell/ui/messageTray.js';
import * as PanelMenu from 'resource:///org/gnome/shell/ui/panelMenu.js';
import * as PopupMenu from 'resource:///org/gnome/shell/ui/popupMenu.js';

import {StatusController} from './controller.js';
import {IncidentNotifier} from './notifier.js';
import {indicatorFor, menuModelFor, notificationText, shouldEnableForSession, unpackReply} from './logic.js';

const BUS_NAME = 'org.natsume.Device1';
const OBJECT_PATH = '/org/natsume/SystemStatus1';
const INTERFACE = 'org.natsume.SystemStatus1';
const REPLY_TYPE = new GLib.VariantType('((bsa(ssa(xssx))))');
const COMPACT_MONITOR_WIDTH = 1366;

function plainLabel(text, styleClass) {
    // Plain text only: set_text never parses markup.
    const label = new St.Label({style_class: styleClass, x_expand: true});
    label.clutter_text.set_line_wrap(true);
    label.clutter_text.set_line_wrap_mode(Pango.WrapMode.WORD_CHAR);
    label.clutter_text.set_ellipsize(Pango.EllipsizeMode.NONE);
    label.clutter_text.set_use_markup(false);
    label.set_text(text);
    return label;
}

function statusDot(color) {
    // The status text always accompanies the dot; color is never the only signal.
    const dot = new St.Widget({style_class: 'natsume-ss-dot', y_align: Clutter.ActorAlign.CENTER});
    dot.set_style(`background-color: ${color};`);
    return dot;
}

const StatusIndicator = GObject.registerClass(
class NatsumeStatusIndicator extends PanelMenu.Button {
    _init() {
        super._init(0.5, 'Natsume System Status', false);
        this.accessible_name = 'System Status';

        const box = new St.BoxLayout({style_class: 'natsume-ss-box'});
        this._dot = new St.Widget({style_class: 'natsume-ss-dot', y_align: Clutter.ActorAlign.CENTER});
        this._text = new St.Label({style_class: 'natsume-ss-text', y_align: Clutter.ActorAlign.CENTER});
        this._text.clutter_text.set_use_markup(false);
        box.add_child(this._dot);
        box.add_child(this._text);
        this.add_child(box);

        // A PopupMenuSection is a transparent container. A non-reactive PopupBaseMenuItem
        // would get the :insensitive pseudo-class and dimmed text (GNOME 46 theme).
        const section = new PopupMenu.PopupMenuSection();
        this._scroll = new St.ScrollView({
            style_class: 'natsume-ss-scroll',
            hscrollbar_policy: St.PolicyType.NEVER,
            vscrollbar_policy: St.PolicyType.AUTOMATIC,
            overlay_scrollbars: true,
            x_expand: true,
        });
        this._content = new St.BoxLayout({vertical: true, x_expand: true, style_class: 'natsume-ss-content'});
        this._scroll.set_child(this._content);
        section.actor.add_child(this._scroll);
        this.menu.addMenuItem(section);
        this._menuStateId = this.menu.connect('open-state-changed', (_m, open) => {
            if (open)
                this._fitMenu();
        });
        this._indicator = null;
    }

    _monitor() {
        return Main.layoutManager.primaryMonitor ?? {width: 1280, height: 800};
    }

    _fitMenu() {
        const m = this._monitor();
        const width = Math.max(240, Math.min(440, m.width - 48));
        const height = Math.max(160, Math.floor(m.height * 0.6));
        this._scroll.set_style(`width: ${width}px; max-height: ${height}px;`);
    }

    render(state) {
        const ind = indicatorFor(state);
        this._indicator = ind;
        const compact = this._monitor().width < COMPACT_MONITOR_WIDTH;
        this._text.set_text(compact ? ind.shortLabel : ind.label);
        this._dot.set_style(`background-color: ${ind.color};`);
        this.accessible_name = `System Status: ${ind.label}`;
        this._renderMenu(menuModelFor(state));
    }

    _renderMenu(model) {
        this._content.destroy_all_children();
        const add = (text, cls) => this._content.add_child(plainLabel(text, cls));
        if (model.notice)
            add(model.notice, 'natsume-ss-notice');
        if (model.emptyText)
            add(model.emptyText, 'natsume-ss-empty');
        const addGroup = (heading, items) => {
            if (items.length === 0)
                return;
            add(heading, 'natsume-ss-heading');
            for (const item of items) {
                const card = new St.BoxLayout({vertical: true, x_expand: true, style_class: 'natsume-ss-incident'});
                card.add_child(plainLabel(item.title, 'natsume-ss-title'));
                const statusRow = new St.BoxLayout({style_class: 'natsume-ss-status-row'});
                statusRow.add_child(statusDot(item.statusColor));
                statusRow.add_child(plainLabel(item.statusLabel, 'natsume-ss-status'));
                card.add_child(statusRow);
                card.add_child(plainLabel(item.message, 'natsume-ss-message'));
                card.add_child(plainLabel(item.time, 'natsume-ss-time'));
                for (const u of item.history) {
                    const head = new St.BoxLayout({style_class: 'natsume-ss-status-row natsume-ss-update-head'});
                    head.add_child(statusDot(u.statusColor));
                    head.add_child(plainLabel(`${u.time}  ${u.statusLabel}`, 'natsume-ss-time'));
                    card.add_child(head);
                    card.add_child(plainLabel(u.message, 'natsume-ss-update-body'));
                }
                this._content.add_child(card);
            }
        };
        addGroup('Active incidents', model.active);
        addGroup('Recently resolved', model.resolved);
    }

    openMenu() {
        this.menu.open();
    }

    destroy() {
        if (this._menuStateId) {
            this.menu.disconnect(this._menuStateId);
            this._menuStateId = 0;
        }
        super.destroy();
    }
});

class DBusClient {
    constructor() {
        this._connection = Gio.DBus.system;
        this._subscriptions = [];
        this._watchId = 0;
    }

    getStatus(cancellable, callback) {
        this._connection.call(
            BUS_NAME, OBJECT_PATH, INTERFACE, 'GetStatus', null, REPLY_TYPE,
            Gio.DBusCallFlags.NO_AUTO_START, 10000, cancellable,
            (conn, res) => {
                try {
                    callback(null, unpackReply(conn.call_finish(res)));
                } catch (e) {
                    if (e.matches?.(Gio.IOErrorEnum, Gio.IOErrorEnum.CANCELLED))
                        return;
                    callback(e, null);
                }
            });
    }

    subscribeChanged(onChanged) {
        const id = this._connection.signal_subscribe(
            BUS_NAME, INTERFACE, 'StatusChanged', OBJECT_PATH, null,
            Gio.DBusSignalFlags.NONE, () => onChanged());
        return () => this._connection.signal_unsubscribe(id);
    }

    watchOwner(onAppeared, onVanished) {
        const id = Gio.bus_watch_name_on_connection(
            this._connection, BUS_NAME, Gio.BusNameWatcherFlags.NONE,
            () => onAppeared(), () => onVanished());
        return () => Gio.bus_unwatch_name(id);
    }
}

export default class SystemStatusExtension extends Extension {
    enable() {
        // The package is installed for every user; only the contest desktop shows it.
        const mode = Main.sessionMode;
        if (!shouldEnableForSession({
            userName: GLib.get_user_name(),
            currentMode: mode.currentMode,
            parentMode: mode.parentMode,
            isLocked: mode.isLocked,
            isGreeter: mode.isGreeter,
        }))
            return;

        this._indicator = new StatusIndicator();
        Main.panel.addToStatusArea(this.uuid, this._indicator, 0, 'right');

        this._notifier = new IncidentNotifier({
            createSource: () => {
                const source = new MessageTray.Source({
                    title: 'System Status',
                    iconName: 'dialog-information-symbolic',
                });
                Main.messageTray.add(source);
                return source;
            },
            createNotification: (source, inc) => {
                const {title, body} = notificationText(inc);
                const notification = new MessageTray.Notification({source, title, body});
                notification.bannerMarkup = false;
                return notification;
            },
            onActivate: () => this._indicator?.openMenu(),
        });
        const dbus = new DBusClient();
        this._timeouts = new Set();

        this._controller = new StatusController({
            getStatus: (c, cb) => dbus.getStatus(c, cb),
            newCancellable: () => new Gio.Cancellable(),
            watchOwner: (a, v) => dbus.watchOwner(a, v),
            subscribeChanged: cb => dbus.subscribeChanged(cb),
            addTimeout: (ms, fn) => {
                const id = GLib.timeout_add(GLib.PRIORITY_DEFAULT, ms, () => {
                    this._timeouts.delete(id);
                    return fn() ? GLib.SOURCE_CONTINUE : GLib.SOURCE_REMOVE;
                });
                this._timeouts.add(id);
                return id;
            },
            removeTimeout: id => {
                if (this._timeouts.delete(id))
                    GLib.Source.remove(id);
            },
            onState: state => this._indicator?.render(state),
            onNotify: inc => this._notifier?.notify(inc),
        });
        this._controller.start();
    }

    disable() {
        this._controller?.destroy();
        this._controller = null;
        for (const id of this._timeouts ?? [])
            GLib.Source.remove(id);
        this._timeouts = null;
        this._notifier?.destroy();
        this._notifier = null;
        this._indicator?.destroy();
        this._indicator = null;
    }
}
