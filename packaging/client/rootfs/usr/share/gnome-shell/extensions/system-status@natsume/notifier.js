// Source/notification bookkeeping. No GNOME imports: platform objects come from injected
// factories so the destroy ordering can be tested with fakes that emulate GNOME 46:
// Notification.destroy() emits 'destroy'; Source.destroy() destroys its notifications
// first and then emits its own 'destroy'; destroying a Source's last notification
// destroys the Source too (unless the Source is already being destroyed).

/**
 * deps:
 *  - createSource(): a new, registered Source
 *  - createNotification(source, incident): a new Notification (plain text)
 *  - onActivate(): called when a notification is activated
 */
export class IncidentNotifier {
    constructor(deps) {
        this._d = deps;
        // {source, notifications: Map} for the live source; replaced when the source dies.
        this._state = null;
        this._destroyed = false;
    }

    _ensureState() {
        if (this._state)
            return this._state;
        const source = this._d.createSource();
        // `alive` holds notifications that have not emitted 'destroy' yet: GNOME may
        // expire one on its own (per-source limit), and it must not be destroyed twice.
        const state = {source, notifications: new Map(), alive: new Set()};
        source.connect('destroy', () => {
            // Only this source's own map is cleared; a newer state is never touched.
            state.notifications.clear();
            state.alive.clear();
            if (this._state === state)
                this._state = null;
        });
        this._state = state;
        return state;
    }

    notify(inc) {
        if (this._destroyed)
            return;
        const state = this._ensureState();
        const {source, notifications, alive} = state;
        const old = notifications.get(inc.id);
        const notification = this._d.createNotification(source, inc);
        notification.connect('activated', () => this._d.onActivate());
        notification.connect('destroy', () => {
            alive.delete(notification);
            if (notifications.get(inc.id) === notification)
                notifications.delete(inc.id);
        });
        notifications.set(inc.id, notification);
        alive.add(notification);
        // Add the new notification before destroying the old one: destroying the last
        // notification of a Source destroys the Source itself.
        source.addNotification(notification);
        if (old && alive.has(old))
            old.destroy();
    }

    destroy() {
        if (this._destroyed)
            return;
        this._destroyed = true;
        const state = this._state;
        this._state = null;
        // Callbacks fired by this destroy only touch their own captured state.
        state?.source.destroy();
    }
}
