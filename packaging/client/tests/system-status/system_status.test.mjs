// Run: node --test packaging/client/tests/system-status/
import test from 'node:test';
import assert from 'node:assert/strict';

import {StatusController} from '../../rootfs/usr/share/gnome-shell/extensions/system-status@natsume/controller.js';
import {
    BACKOFF_MAX_MS, backoffDelay, indicatorFor, menuModelFor,
    parseSnapshot, formatLocalTime, shouldEnableForSession, NotificationTracker,
} from '../../rootfs/usr/share/gnome-shell/extensions/system-status@natsume/logic.js';

import {IncidentNotifier} from '../../rootfs/usr/share/gnome-shell/extensions/system-status@natsume/notifier.js';

const NOW = 1_800_000_000_000;
const inc = (id, ...updates) => [id, `Title ${id}`, updates.map(([r, s, m = `msg ${r}`, t = NOW - 1000]) => [r, s, m, t])];
const body = (status, incidents = [], online = true) => [online, status, incidents];

class Harness {
    constructor() {
        this.owner = false;
        this.calls = [];
        this.timers = new Map();
        this.nextTimer = 1;
        this.states = [];
        this.notified = [];
        this.unwatched = false;
        this.unsubscribed = false;
        this.ctl = new StatusController({
            getStatus: (c, cb) => this.calls.push({c, cb}),
            newCancellable: () => ({cancelled: false, cancel() { this.cancelled = true; }}),
            watchOwner: (a, v) => {
                this.appear = a; this.vanish = v;
                return () => { this.unwatched = true; };
            },
            subscribeChanged: cb => {
                this.changed = cb;
                return () => { this.unsubscribed = true; };
            },
            addTimeout: (ms, fn) => { const id = this.nextTimer++; this.timers.set(id, {ms, fn}); return id; },
            removeTimeout: id => this.timers.delete(id),
            onState: s => this.states.push(s),
            onNotify: i => this.notified.push(i),
        });
        this.ctl.start();
    }
    get last() { return this.states.at(-1); }
    reply(i, b) { this.calls[i].cb(null, b); }
    fail(i) { this.calls[i].cb(new Error('boom'), null); }
    connect(b) { this.appear(); this.reply(this.calls.length - 1, b); }
    fire() { const [id, t] = [...this.timers][0]; this.timers.delete(id); t.fn(); }
}

test('first load shows unavailable, then syncs without notifications', () => {
    const h = new Harness();
    assert.equal(indicatorFor(h.last).label, 'Status Unavailable');
    assert.equal(indicatorFor(h.last).color, '#8d8d8d');
    h.connect(body('identified', [inc('a', [2, 'identified'], [1, 'investigating'])]));
    assert.equal(indicatorFor(h.last).label, 'Issue Identified');
    assert.equal(h.notified.length, 0);
});

test('green normal state', () => {
    const h = new Harness();
    h.connect(body('operational'));
    const i = indicatorFor(h.last);
    assert.equal(i.label, 'All Systems Operational');
    assert.equal(i.shortLabel, 'Operational');
    assert.equal(i.color, '#24a148');
    assert.equal(menuModelFor(h.last).emptyText, 'No active incidents.');
});

test('never operational before first read, on vanish, or on failure', () => {
    const h = new Harness();
    h.appear();
    assert.equal(indicatorFor(h.last).status, 'unavailable');
    h.reply(0, body('operational'));
    assert.equal(indicatorFor(h.last).status, 'operational');
    h.vanish();
    assert.equal(indicatorFor(h.last).status, 'unavailable');
    h.appear();
    h.fail(h.calls.length - 1);
    assert.equal(indicatorFor(h.last).status, 'unavailable');
    assert.equal(menuModelFor(h.last).emptyText, null);
});

test('offline keeps last content with notice', () => {
    const h = new Harness();
    h.connect(body('investigating', [inc('a', [1, 'investigating'])]));
    h.vanish();
    const m = menuModelFor(h.last);
    assert.equal(m.active.length, 1);
    assert.match(m.notice, /Disconnected/);
    assert.equal(indicatorFor(h.last).color, '#8d8d8d');
});

test('daemon reporting offline is gray and keeps content', () => {
    const h = new Harness();
    h.connect(body('investigating', [inc('a', [1, 'investigating'])]));
    h.changed();
    h.reply(h.calls.length - 1, body('unavailable', [], false));
    assert.equal(indicatorFor(h.last).label, 'Status Unavailable');
    assert.equal(menuModelFor(h.last).active.length, 1);
});

test('status update notifies once; same revision does not repeat', () => {
    const h = new Harness();
    h.connect(body('investigating', [inc('a', [1, 'investigating'])]));
    h.changed();
    h.reply(1, body('identified', [inc('a', [2, 'identified'], [1, 'investigating'])]));
    assert.equal(h.notified.length, 1);
    assert.equal(h.notified[0].latest.revision, 2);
    h.changed();
    h.reply(2, body('identified', [inc('a', [2, 'identified'], [1, 'investigating'])]));
    assert.equal(h.notified.length, 1);
});

test('multiple incidents: count label by server status, one notification each', () => {
    const h = new Harness();
    h.connect(body('operational'));
    h.changed();
    h.reply(1, body('identified', [inc('a', [1, 'identified']), inc('b', [1, 'investigating'])]));
    assert.equal(indicatorFor(h.last).label, '2 Active Incidents');
    assert.equal(indicatorFor(h.last).color, '#ff832b');
    assert.equal(h.notified.length, 2);
});

test('reconnect delivers only latest per incident, no replay of intermediates', () => {
    const h = new Harness();
    h.connect(body('investigating', [inc('a', [1, 'investigating'])]));
    h.vanish();
    h.appear();
    h.reply(1, body('monitoring', [inc('a', [4, 'monitoring'], [3, 'identified'], [2, 'identified'], [1, 'investigating'])]));
    assert.equal(h.notified.length, 1);
    assert.equal(h.notified[0].latest.revision, 4);
});

test('service restart with unchanged data does not renotify', () => {
    const h = new Harness();
    const b = body('identified', [inc('a', [2, 'identified'])]);
    h.connect(b);
    h.vanish();
    h.appear();
    h.reply(1, b);
    assert.equal(h.notified.length, 0);
});

test('resolved: notify only if tracked unresolved, status resolved and highest revision', () => {
    const h = new Harness();
    h.connect(body('investigating', [inc('a', [1, 'investigating']), inc('c', [1, 'investigating'])]));
    h.vanish();
    h.appear();
    h.reply(1, body('resolved', [
        inc('a', [5, 'resolved', 'fixed', NOW - 1000], [1, 'investigating']),
        inc('c', [4, 'resolved', 'fixed', NOW - 1000], [1, 'investigating']),
        inc('never', [6, 'resolved', 'fixed', NOW - 1000], [1, 'investigating']),
    ]));
    // 'never' has the highest revision but was not tracked: nothing else is promoted.
    assert.deepEqual(h.notified.map(i => i.id), []);
    assert.equal(indicatorFor(h.last).label, 'Issue Resolved');
});

test('expiry from the snapshot does not notify', () => {
    const h = new Harness();
    h.connect(body('resolved', [inc('a', [2, 'resolved'], [1, 'investigating'])]));
    h.changed();
    h.reply(1, body('operational', [inc('a', [2, 'resolved'], [1, 'investigating'])]));
    h.changed();
    h.reply(2, body('operational'));
    assert.equal(h.notified.length, 0);
    assert.equal(menuModelFor(h.last).resolved.length, 0);
});

test('failure backoff, retry, and reset', () => {
    const h = new Harness();
    h.appear();
    h.fail(0);
    assert.equal([...h.timers.values()][0].ms, 1000);
    h.fire();
    h.fail(1);
    assert.equal([...h.timers.values()][0].ms, 2000);
    h.fire();
    h.reply(2, body('operational'));
    assert.equal(h.timers.size, 0);
    assert.equal(backoffDelay(50), BACKOFF_MAX_MS);
});

test('late callback after vanish is ignored; StatusChanged during call coalesces', () => {
    const h = new Harness();
    h.appear();
    h.changed();
    h.changed();
    assert.equal(h.calls.length, 1);
    h.vanish();
    assert.equal(h.calls[0].c.cancelled, true);
    h.reply(0, body('operational'));
    assert.equal(indicatorFor(h.last).status, 'unavailable');
    h.appear();
    h.reply(1, body('operational'));
    h.changed();
    h.changed();
    h.reply(2, body('operational'));
    assert.equal(h.calls.length, 4); // exactly one follow-up read
});

test('malformed reply is a failure', () => {
    const h = new Harness();
    h.appear();
    h.reply(0, [true, 'bogus', []]);
    assert.equal(indicatorFor(h.last).status, 'unavailable');
    assert.equal(h.timers.size, 1);
    assert.throws(() => parseSnapshot([true, 'operational', [['a', 't', []]]]));
    assert.throws(() => parseSnapshot([true, 'operational', [['a', 't', [[1.5, 'resolved', 'm', 1]]]]]));
});

test('re-enable: fresh controller syncs without replay', () => {
    const h = new Harness();
    const b = body('identified', [inc('a', [2, 'identified'])]);
    h.connect(b);
    h.ctl.destroy();
    const h2 = new Harness();
    h2.connect(b);
    assert.equal(h.notified.length + h2.notified.length, 0);
});

test('cleanup: destroy cancels call, timers, signals, and ignores late replies', () => {
    const h = new Harness();
    h.appear();
    h.fail(0);
    h.fire();
    assert.equal(h.calls.length, 2);
    h.ctl.destroy();
    assert.equal(h.calls[1].c.cancelled, true);
    assert.equal(h.unwatched && h.unsubscribed, true);
    const n = h.states.length;
    h.reply(1, body('identified', [inc('a', [1, 'identified'])]));
    h.changed();
    assert.equal(h.states.length, n);
    assert.equal(h.notified.length, 0);
    h.ctl.destroy(); // idempotent

    const h2 = new Harness();
    h2.appear();
    h2.fail(0);
    assert.equal(h2.timers.size, 1);
    h2.ctl.destroy();
    assert.equal(h2.timers.size, 0);
});

test('menu keeps plain text and local-time update history', () => {
    const h = new Harness();
    h.connect(body('identified', [inc('a', [2, 'identified', '<b>x</b> & y', NOW], [1, 'investigating', 'first', NOW - 60000])]));
    const m = menuModelFor(h.last);
    assert.equal(m.active[0].message, '<b>x</b> & y');
    assert.equal(m.active[0].history.length, 1);
    assert.equal(m.active[0].history[0].message, 'first');
    assert.match(m.active[0].time, /^\d{4}-\d\d-\d\d \d\d:\d\d:\d\d$/);
    assert.equal(formatLocalTime(NaN), 'unknown time');
});

test('session mode decision', () => {
    const base = {userName: 'teams', currentMode: 'user', parentMode: null, isLocked: false, isGreeter: false};
    assert.equal(shouldEnableForSession(base), true);
    assert.equal(shouldEnableForSession({...base, currentMode: 'ubuntu', parentMode: 'user'}), true);
    assert.equal(shouldEnableForSession({...base, currentMode: 'unlock-dialog', isLocked: true}), false);
    assert.equal(shouldEnableForSession({...base, currentMode: 'unlock-dialog', parentMode: 'user', isLocked: true}), false);
    assert.equal(shouldEnableForSession({...base, userName: 'gdm', currentMode: 'gdm', isGreeter: true}), false);
    assert.equal(shouldEnableForSession({...base, userName: 'alice', currentMode: 'ubuntu', parentMode: 'user'}), false);
    assert.equal(shouldEnableForSession({...base, currentMode: 'initial-setup'}), false);
});

const snap = (...ids) => parseSnapshot(body('investigating', ids.map(([id, rev, st = 'investigating']) => inc(id, [rev, st]))));

test('tracker keeps present incidents beyond the cap and notifies once', () => {
    const t = new NotificationTracker();
    t.process(snap(['long', 1]), true);
    let longNotified = 0;
    for (let i = 0; i < 200; i++) {
        const out = t.process(snap(['long', 1], [`n${i}`, 1]), true);
        longNotified += out.filter(x => x.id === 'long').length;
        assert.equal(out.filter(x => x.id === `n${i}`).length, 1);
    }
    assert.equal(longNotified, 0);
    // Even when 70 incidents are present at once, none is re-notified.
    const many = Array.from({length: 70}, (_, i) => [`m${i}`, 1]);
    t.process(snap(...many), true);
    assert.equal(t.process(snap(...many), true).length, 0);
    assert.ok(t._seen.size <= 70);
});

test('tracker does not re-notify a still-present resolved incident', () => {
    const t = new NotificationTracker();
    t.process(snap(['r', 1]), true);
    const first = t.process(parseSnapshot(body('resolved', [inc('r', [2, 'resolved', 'ok', NOW - 1000])])), true);
    assert.equal(first.length, 1);
    for (let i = 0; i < 100; i++) {
        const out = t.process(parseSnapshot(body('investigating', [
            inc('r', [2, 'resolved', 'ok', NOW - 1000]), inc(`x${i}`, [1, 'investigating'])])), true);
        assert.equal(out.filter(x => x.id === 'r').length, 0);
    }
});

// Fakes emulating GNOME 46 messageTray semantics.
class FakeEmitter {
    constructor() { this.h = {}; }
    connect(n, f) { (this.h[n] ??= []).push(f); }
    emit(n) { for (const f of [...(this.h[n] ?? [])]) f(); }
}
class FakeNotification extends FakeEmitter {
    constructor(source, id) { super(); this.source = source; this.id = id; this.destroyed = false; }
    destroy() {
        if (this.destroyed)
            throw new Error('notification destroyed twice');
        this.destroyed = true;
        this.emit('destroy');
    }
}
class FakeSource extends FakeEmitter {
    constructor() { super(); this.notifications = []; this.destroyed = false; this.inDestruction = false; }
    addNotification(n) {
        if (this.notifications.includes(n))
            return;
        // GNOME 46 MAX_NOTIFICATIONS_PER_SOURCE: the oldest one expires.
        while (this.notifications.length >= 3)
            this.notifications[0].destroy();
        n.connect('destroy', () => {
            const i = this.notifications.indexOf(n);
            if (i < 0)
                throw new Error('Notification was already removed previously');
            this.notifications.splice(i, 1);
            if (!this.inDestruction && this.notifications.length === 0)
                this.destroy();
        });
        this.notifications.push(n);
    }
    destroy() {
        if (this.destroyed)
            throw new Error('source destroyed twice');
        this.inDestruction = true;
        while (this.notifications.length > 0)
            this.notifications[0].destroy();
        this.destroyed = true;
        this.emit('destroy');
    }
}
function notifierHarness() {
    const sources = [];
    const n = new IncidentNotifier({
        createSource: () => { const s = new FakeSource(); sources.push(s); return s; },
        createNotification: (s, i) => new FakeNotification(s, i.id),
        onActivate: () => {},
    });
    return {n, sources};
}
const I = id => ({id});

test('notifier: disable then late destroy signals are safe, double disable too', () => {
    const {n, sources} = notifierHarness();
    n.notify(I('a'));
    n.notify(I('b'));
    n.destroy();
    n.destroy();
    assert.equal(sources[0].destroyed, true);
    n.notify(I('c')); // ignored after destroy
    assert.equal(sources.length, 1);
    sources[0].emit('destroy'); // late signal
});

test('notifier: replacing the only notification keeps a valid source', () => {
    const {n, sources} = notifierHarness();
    n.notify(I('a'));
    n.notify(I('a'));
    assert.equal(sources.length, 1);
    assert.equal(sources[0].destroyed, false);
    assert.equal(sources[0].notifications.length, 1);
    assert.equal(n._state.notifications.get('a'), sources[0].notifications[0]);
});

test('notifier: externally destroyed source is recreated; stale source never clears newer state', () => {
    const {n, sources} = notifierHarness();
    n.notify(I('a'));
    sources[0].destroy(); // e.g. user clears the last notification
    n.notify(I('a'));
    assert.equal(sources.length, 2);
    const fresh = n._state;
    sources[0].emit('destroy'); // stale late signal
    assert.equal(n._state, fresh);
    assert.equal(fresh.notifications.size, 1);
    n.notify(I('b'));
    assert.equal(sources.length, 2);
});

test('notifier: re-enable with old source signals firing afterwards', () => {
    const a = notifierHarness();
    a.n.notify(I('x'));
    a.n.destroy();
    const b = notifierHarness();
    b.n.notify(I('x'));
    a.sources[0].emit('destroy');
    assert.equal(b.n._state.notifications.size, 1);
    assert.equal(b.sources[0].destroyed, false);
});

test('notifier: an incident notification expired by the per-source limit is not destroyed again', () => {
    const {n, sources} = notifierHarness();
    for (const id of ['a', 'b', 'c', 'd'])
        n.notify(I(id)); // 'a' expires when 'd' is added
    assert.deepEqual(sources[0].notifications.map(x => x.id), ['b', 'c', 'd']);
    n.notify(I('a')); // replacement of an already expired notification
    assert.equal(sources.length, 1);
    assert.deepEqual(sources[0].notifications.map(x => x.id), ['c', 'd', 'a']);
    n.destroy();
    assert.equal(sources[0].destroyed, true);
});

test('menu shows each update exactly once: latest in the card, history only older', () => {
    const h = new Harness();
    h.connect(body('identified', [inc('a',
        [3, 'identified', 'latest msg', NOW], [2, 'investigating', 'mid msg', NOW - 2000], [1, 'investigating', 'old msg', NOW - 4000])]));
    const item = menuModelFor(h.last).active[0];
    assert.equal(item.message, 'latest msg');
    assert.equal(item.statusLabel, 'Identified');
    assert.equal(item.statusColor, '#ff832b');
    assert.deepEqual(item.history.map(u => u.message), ['mid msg', 'old msg']);
    const rendered = JSON.stringify(item);
    assert.equal(rendered.split('latest msg').length - 1, 1);
});

for (const skew of [10 * 60 * 1000, -10 * 60 * 1000]) {
    test(`live resolve notifies once under local clock skew ${skew}`, () => {
        // Server times stay at NOW; the local clock is irrelevant to the tracker.
        const h = new Harness();
        h.connect(body('investigating', [inc('a', [1, 'investigating', 'x', NOW - skew])]));
        h.changed();
        h.reply(1, body('resolved', [inc('a', [2, 'resolved', 'fixed', NOW - skew], [1, 'investigating'])]));
        assert.deepEqual(h.notified.map(i => i.latest.revision), [2]);
        h.changed();
        h.reply(2, body('resolved', [inc('a', [2, 'resolved', 'fixed', NOW - skew], [1, 'investigating'])]));
        assert.equal(h.notified.length, 1);
    });
}

test('reconnect after a long gap does not replay an old resolution', () => {
    const h = new Harness();
    h.connect(body('investigating', [inc('a', [1, 'investigating']), inc('b', [1, 'investigating'])]));
    h.vanish();
    h.appear();
    const long = 60 * 60 * 1000;
    h.reply(1, body('investigating', [
        inc('a', [2, 'resolved', 'old fix', NOW - long], [1, 'investigating']),
        inc('b', [3, 'identified', 'fresh', NOW])]));
    assert.deepEqual(h.notified.map(i => i.id), ['b']);
});

test('reconnect with a progressed incident notifies once with the latest only; resolution needs status resolved', () => {
    const h = new Harness();
    h.connect(body('investigating', [inc('a', [1, 'investigating', 'x', NOW - 600000]), inc('b', [1, 'investigating'])]));
    h.vanish();
    h.appear();
    h.reply(1, body('investigating', [
        inc('a', [4, 'monitoring', 'm', NOW - 1000], [3, 'identified'], [2, 'identified'], [1, 'investigating']),
        inc('b', [3, 'resolved', 'done', NOW], [2, 'monitoring'], [1, 'investigating'])]));
    assert.deepEqual(h.notified.map(i => [i.id, i.latest.revision]), [['a', 4]]);
});

test('reconnect after failure treats the next snapshot as non-live', () => {
    const h = new Harness();
    h.connect(body('investigating', [inc('a', [1, 'investigating', 'x', NOW])]));
    h.changed();
    h.fail(1);
    h.fire();
    h.reply(2, body('investigating', [inc('a', [3, 'resolved', 'ancient', NOW - 3600_000], [2, 'monitoring'], [1, 'investigating']),
        inc('z', [1, 'investigating', 'y', NOW])]));
    assert.deepEqual(h.notified.map(i => i.id), ['z']);
});

const HOUR = 3600_000;
function offlineThenReconnect(status, incidents) {
    const h = new Harness();
    h.connect(body('investigating', [inc('a', [1, 'investigating']), inc('b', [1, 'investigating'])]));
    h.vanish();
    h.appear();
    h.reply(1, body(status, incidents));
    return h.notified.map(i => i.id);
}

test('1h offline, single old resolved incident: operational stays silent, resolved notifies once', () => {
    const one = () => [inc('a', [2, 'resolved', 'fixed', NOW - HOUR], [1, 'investigating'])];
    assert.deepEqual(offlineThenReconnect('operational', one()), []);
    assert.deepEqual(offlineThenReconnect('unavailable', one()), []);
    assert.deepEqual(offlineThenReconnect('resolved', one()), ['a']);
});

test('status resolved: only the highest revision notifies, even with identical timestamps', () => {
    assert.deepEqual(offlineThenReconnect('resolved', [
        inc('a', [3, 'resolved', 'one', NOW - 1000]), inc('b', [4, 'resolved', 'two', NOW - 1000])]), ['b']);
});

test('status resolved: a regressed timestamp does not beat a higher revision', () => {
    assert.deepEqual(offlineThenReconnect('resolved', [
        inc('a', [3, 'resolved', 'newer clock', NOW - 1000]), inc('b', [4, 'resolved', 'older clock', NOW - 9000])]), ['b']);
});

test('active status after offline: a resolution tracked earlier is not replayed', () => {
    // A and B active at 12:00, offline from 12:01, A resolved at 12:02, reconnect at 13:00.
    assert.deepEqual(offlineThenReconnect('identified', [
        inc('a', [2, 'resolved', 'fixed', NOW - HOUR], [1, 'investigating']),
        inc('b', [1, 'investigating', 'still', NOW - HOUR - 120000])]), []);
    assert.deepEqual(offlineThenReconnect('monitoring', [inc('a', [2, 'resolved', 'fixed', NOW])]), []);
});

test('live resolution while another incident is active still notifies', () => {
    const t = new NotificationTracker();
    t.process(snap(['a', 1], ['b', 1]), true);
    const out = t.process(parseSnapshot(body('investigating', [
        inc('a', [2, 'resolved', 'fixed', NOW], [1, 'investigating']), inc('b', [1, 'investigating'])])), true);
    assert.deepEqual(out.map(i => i.id), ['a']);
});

test('resolved incident never seen before never notifies, live or not', () => {
    const t = new NotificationTracker();
    t.process(snap(['b', 1]), true);
    const resolved = () => parseSnapshot(body('resolved', [inc('x', [5, 'resolved', 'fixed', NOW])]));
    assert.deepEqual(t.process(resolved(), true), []);
    const t2 = new NotificationTracker();
    t2.process(snap(['b', 1]), true);
    assert.deepEqual(t2.process(resolved(), false), []);
});
