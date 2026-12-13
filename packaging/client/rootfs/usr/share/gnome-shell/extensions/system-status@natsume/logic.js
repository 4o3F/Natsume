// Pure logic for the System Status extension. No GNOME imports: unit-tested with node.

export const BACKOFF_BASE_MS = 1000;
export const BACKOFF_MAX_MS = 30000;
const MAX_TRACKED = 64;
export const CONTEST_USER = 'teams';

export const SERVER_STATUSES = [
    'operational', 'investigating', 'identified', 'monitoring', 'resolved', 'unavailable',
];
const UPDATE_STATUSES = ['investigating', 'identified', 'monitoring', 'resolved'];

export const STATUS_LABEL = {
    operational: 'All Systems Operational',
    investigating: 'Investigating',
    identified: 'Issue Identified',
    monitoring: 'Monitoring',
    resolved: 'Issue Resolved',
    unavailable: 'Status Unavailable',
};
export const STATUS_SHORT_LABEL = {
    ...STATUS_LABEL,
    operational: 'Operational',
};
// Menu/notification wording for an individual update status.
export const UPDATE_LABEL = {
    investigating: 'Investigating',
    identified: 'Identified',
    monitoring: 'Monitoring',
    resolved: 'Resolved',
};
// Fixed colors: green, yellow, orange, blue, green, gray.
export const STATUS_COLOR = {
    operational: '#24a148',
    investigating: '#f1c21b',
    identified: '#ff832b',
    monitoring: '#4589ff',
    resolved: '#24a148',
    unavailable: '#8d8d8d',
};

const isSafeInt = v => Number.isSafeInteger(v);

/**
 * Validate and normalise the unpacked GetStatus() body: [online, status, [[id, title, [[rev, status, msg, ms]...]]...]].
 * Throws on any contract violation so the caller treats it as a read failure.
 */
export function parseSnapshot(body) {
    if (!Array.isArray(body) || body.length !== 3)
        throw new Error('malformed status structure');
    const [online, status, rawIncidents] = body;
    if (typeof online !== 'boolean')
        throw new Error('online is not boolean');
    if (!SERVER_STATUSES.includes(status))
        throw new Error('unknown status');
    if (!Array.isArray(rawIncidents))
        throw new Error('incidents is not an array');
    const seen = new Set();
    const incidents = rawIncidents.map(raw => {
        if (!Array.isArray(raw) || raw.length !== 3)
            throw new Error('malformed incident');
        const [id, title, rawUpdates] = raw;
        if (typeof id !== 'string' || typeof title !== 'string' || !Array.isArray(rawUpdates) || rawUpdates.length === 0)
            throw new Error('malformed incident fields');
        if (seen.has(id))
            throw new Error('duplicate incident id');
        seen.add(id);
        const updates = rawUpdates.map(u => {
            if (!Array.isArray(u) || u.length !== 4)
                throw new Error('malformed update');
            const [revision, ustatus, message, createdMs] = u;
            if (!isSafeInt(revision) || !isSafeInt(createdMs) || typeof message !== 'string' ||
                !UPDATE_STATUSES.includes(ustatus))
                throw new Error('malformed update fields');
            return {revision, status: ustatus, message, createdMs};
        });
        return {id, title, updates, latest: updates[0], resolved: updates[0].status === 'resolved'};
    });
    return {online, status, incidents};
}

/** Unpack a GLib.Variant body ((bsa(ssa(xssx)))) into plain JS. */
export function unpackReply(variant) {
    const inner = variant.get_child_value(0).deepUnpack();
    return inner;
}

/** Exponential backoff for failed reads (attempt starts at 1). */
export function backoffDelay(attempt) {
    const n = Math.max(1, attempt);
    return Math.min(BACKOFF_MAX_MS, BACKOFF_BASE_MS * 2 ** (n - 1));
}

export function formatLocalTime(ms) {
    const d = new Date(ms);
    if (Number.isNaN(d.getTime()))
        return 'unknown time';
    const p = (n, w = 2) => String(n).padStart(w, '0');
    return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ` +
        `${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}`;
}

/**
 * Indicator for the top bar. `state` = {snapshot|null, connected}.
 * Never reports operational unless connected, online and the server says so.
 */
export function indicatorFor(state) {
    const {snapshot, connected} = state;
    const unavailable = () => ({
        status: 'unavailable', color: STATUS_COLOR.unavailable,
        label: STATUS_LABEL.unavailable, shortLabel: STATUS_SHORT_LABEL.unavailable,
    });
    if (!connected || snapshot === null || !snapshot.online || snapshot.status === 'unavailable')
        return unavailable();
    const status = snapshot.status;
    const active = snapshot.incidents.filter(i => !i.resolved).length;
    if (active >= 2 && status !== 'operational' && status !== 'resolved') {
        return {
            status, color: STATUS_COLOR[status],
            label: `${active} Active Incidents`, shortLabel: `${active} Incidents`,
        };
    }
    return {
        status, color: STATUS_COLOR[status],
        label: STATUS_LABEL[status], shortLabel: STATUS_SHORT_LABEL[status],
    };
}

/** Menu content. Offline keeps the last snapshot's incidents and adds a notice. */
export function menuModelFor(state) {
    const {snapshot, connected} = state;
    const incidents = snapshot ? snapshot.incidents : [];
    // Each update appears exactly once: the latest in the card head, older ones in history.
    const toItem = i => ({
        id: i.id, title: i.title, status: i.latest.status, statusLabel: UPDATE_LABEL[i.latest.status],
        statusColor: STATUS_COLOR[i.latest.status],
        message: i.latest.message, time: formatLocalTime(i.latest.createdMs),
        history: i.updates.slice(1).map(u => ({
            revision: u.revision, status: u.status, statusLabel: UPDATE_LABEL[u.status],
            statusColor: STATUS_COLOR[u.status], message: u.message, time: formatLocalTime(u.createdMs),
        })),
    });
    const active = incidents.filter(i => !i.resolved).map(toItem);
    const resolved = incidents.filter(i => i.resolved).map(toItem);
    let notice = null;
    if (!connected || snapshot === null || !snapshot.online) {
        notice = snapshot === null
            ? 'Status service is unavailable. Current status is unknown.'
            : 'Disconnected from the status service. Showing the last known information.';
    }
    return {
        notice, active, resolved,
        emptyText: active.length === 0 && snapshot !== null && snapshot.online && connected ? 'No active incidents.' : null,
    };
}

/**
 * Decides which incident versions deserve a notification, without comparing the local
 * clock with server timestamps (workstation clock skew must not matter).
 * - The first successful read only synchronises.
 * - Live snapshot (consecutive on the same connection): any newer revision of a tracked
 *   incident, or a new unresolved incident, notifies; resolution included.
 * - First snapshot after a reconnect: merged to the latest state, one notification per
 *   incident. Unresolved incidents with a newer revision notify. A resolved incident
 *   notifies only if the daemon-computed top-level status is 'resolved', it carries the
 *   highest revision among all resolved incidents in the snapshot (revisions are global,
 *   so equal or regressed timestamps never matter), that revision is newer than tracked,
 *   and it was tracked unresolved before the disconnect. At most one such notification.
 * An incident first seen already resolved never notifies.
 */
export class NotificationTracker {
    constructor() {
        this._seen = new Map(); // id -> {revision, resolved} of the latest state seen
        this._initialized = false;
    }

    /** @returns {Array} incidents to notify (latest version only). */
    process(snapshot, live) {
        const out = [];
        let newestResolved = null;
        if (!live && snapshot.status === 'resolved') {
            for (const inc of snapshot.incidents) {
                if (inc.resolved && (newestResolved === null || inc.latest.revision > newestResolved.latest.revision))
                    newestResolved = inc;
            }
        }
        for (const inc of snapshot.incidents) {
            const rev = inc.latest.revision;
            const prev = this._seen.get(inc.id);
            const newer = prev === undefined || rev > prev.revision;
            if (this._initialized && newer) {
                if (!inc.resolved)
                    out.push(inc);
                else if (prev !== undefined && (live || (!prev.resolved && inc === newestResolved)))
                    out.push(inc);
            }
            if (newer)
                this._seen.set(inc.id, {revision: rev, resolved: inc.resolved});
        }
        this._initialized = true;
        // Evict oldest-first, but never an incident present in this snapshot: it would be
        // re-notified on the next read. The map may exceed the cap while all are present.
        if (this._seen.size > MAX_TRACKED) {
            const present = new Set(snapshot.incidents.map(i => i.id));
            for (const id of this._seen.keys()) {
                if (this._seen.size <= MAX_TRACKED)
                    break;
                if (!present.has(id))
                    this._seen.delete(id);
            }
        }
        return out;
    }
}

/**
 * Whether the extension may show itself. Only the contest user on the normal desktop:
 * mode 'user' or a mode inheriting from it (e.g. 'ubuntu'); never lock screen or greeter.
 * Mirrors GNOME 46 extensionSystem, which matches metadata session-modes against
 * currentMode and parentMode.
 */
export function shouldEnableForSession({userName, currentMode, parentMode, isLocked, isGreeter}) {
    if (userName !== CONTEST_USER || isLocked || isGreeter)
        return false;
    return currentMode === 'user' || parentMode === 'user';
}

export function notificationText(inc) {
    return {
        title: inc.title,
        body: `${UPDATE_LABEL[inc.latest.status]}: ${inc.latest.message}`,
    };
}
