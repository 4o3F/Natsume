// Status controller: owns the read/backoff/dedup state machine. All platform access
// (D-Bus, timers, UI) is injected so it can be tested without GNOME.
import {NotificationTracker, backoffDelay, parseSnapshot} from './logic.js';

/**
 * deps:
 *  - getStatus(cancellable, callback(error, rawBody)): one asynchronous GetStatus call
 *  - newCancellable(): object with cancel()
 *  - watchOwner(onAppeared, onVanished): returns unwatch function
 *  - subscribeChanged(onChanged): returns unsubscribe function
 *  - addTimeout(ms, fn): returns id; removeTimeout(id)
 *  - onState({snapshot, connected}): render callback
 *  - onNotify(incident): emit one notification
 */
export class StatusController {
    constructor(deps) {
        this._d = deps;
        this._tracker = new NotificationTracker();
        this._snapshot = null;
        this._connected = false;
        this._live = false; // a previous snapshot arrived on the current connection
        this._ownerPresent = false;
        this._generation = 0;
        this._cancellable = null;
        this._inFlight = false;
        this._dirty = false;
        this._retryId = null;
        this._failures = 0;
        this._destroyed = false;
        this._unwatch = null;
        this._unsubscribe = null;
    }

    start() {
        this._emit();
        this._unsubscribe = this._d.subscribeChanged(() => this._refresh());
        this._unwatch = this._d.watchOwner(
            () => {
                this._ownerPresent = true;
                this._refresh();
            },
            () => {
                this._ownerPresent = false;
                this._invalidateCall();
                this._clearRetry();
                this._failures = 0;
                this._connected = false;
                this._live = false;
                this._emit();
            });
    }

    destroy() {
        if (this._destroyed)
            return;
        this._destroyed = true;
        this._invalidateCall();
        this._clearRetry();
        if (this._unsubscribe)
            this._unsubscribe();
        if (this._unwatch)
            this._unwatch();
        this._unsubscribe = null;
        this._unwatch = null;
    }

    _emit() {
        if (!this._destroyed)
            this._d.onState({snapshot: this._snapshot, connected: this._connected});
    }

    _invalidateCall() {
        this._generation++;
        if (this._cancellable)
            this._cancellable.cancel();
        this._cancellable = null;
        this._inFlight = false;
        this._dirty = false;
    }

    _clearRetry() {
        if (this._retryId !== null) {
            this._d.removeTimeout(this._retryId);
            this._retryId = null;
        }
    }

    _refresh() {
        if (this._destroyed || !this._ownerPresent)
            return;
        this._clearRetry();
        if (this._inFlight) {
            this._dirty = true; // coalesce: re-read once the current call returns
            return;
        }
        this._inFlight = true;
        const generation = this._generation;
        const cancellable = this._d.newCancellable();
        this._cancellable = cancellable;
        this._d.getStatus(cancellable, (error, body) => {
            if (this._destroyed || generation !== this._generation)
                return; // late callback
            this._inFlight = false;
            this._cancellable = null;
            let snapshot = null;
            if (!error) {
                try {
                    snapshot = parseSnapshot(body);
                } catch (e) {
                    error = e;
                }
            }
            if (error)
                this._onFailure();
            else
                this._onSnapshot(snapshot);
        });
    }

    _onFailure() {
        this._connected = false;
        this._live = false;
        this._dirty = false;
        this._failures++;
        this._emit();
        if (this._ownerPresent) {
            this._retryId = this._d.addTimeout(backoffDelay(this._failures), () => {
                this._retryId = null;
                this._refresh();
                return false;
            });
        }
    }

    _onSnapshot(snapshot) {
        this._failures = 0;
        if (snapshot.online) {
            this._connected = true;
            this._snapshot = snapshot;
            const pending = this._tracker.process(snapshot, this._live);
            this._live = true;
            this._emit();
            for (const inc of pending)
                this._d.onNotify(inc);
        } else {
            // Daemon reports itself offline: keep last content, show disconnected.
            this._connected = false;
            this._live = false;
            this._emit();
        }
        if (this._dirty) {
            this._dirty = false;
            this._refresh();
        }
    }
}
