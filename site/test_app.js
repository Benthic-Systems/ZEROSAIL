/* ZEROSAIL: node tests for the pure app.js helpers (no DOM, no dependencies).
 * Run: node test_app.js
 */
'use strict';

var assert = require('assert');
var api = require('./app.js');

var passed = 0;
var failed = 0;

function check(name, fn) {
  try {
    fn();
    passed += 1;
    console.log('PASS  ' + name);
  } catch (err) {
    failed += 1;
    console.log('FAIL  ' + name + ': ' + (err && err.message ? err.message : err));
  }
}

function ev(id, state, targetMs) {
  return { id: id, label: id, state: state, _targetMs: targetMs };
}

check('module exports the pure helpers', function () {
  ['esc', 'num', 'formatClock', 'formatDuration', 'stageTimeParts', 'stageTimeHtml',
    'normState', 'normalizeEvent', 'fromCanonical',
    'parseDoc', 'pickHero', 'dockQuiet', 'mastheadLabel', 'safeFeed',
    'pillClassFor', 'stateClass', 'partRank', 'sortDiveLog', 'diveLogItemHtml',
    'rowFor', 'heroClockText', 'currentStageText', 'parseIsoTimestamp', 'resolveTargetMs', 'documentAgeText', 'updatedStamp', 'nextPollDelay',
    'buildSyntheticDoc'].forEach(function (key) {
    assert.strictEqual(typeof api[key], 'function', 'missing helper ' + key);
  });
});

check('normState aliases', function () {
  assert.strictEqual(api.normState('QUEUED'), 'QUEUED');
  assert.strictEqual(api.normState('PENDING'), 'QUEUED');
  assert.strictEqual(api.normState('COUNTING'), 'COUNTING');
  assert.strictEqual(api.normState('ARMED'), 'COUNTING');
  assert.strictEqual(api.normState('DIVING'), 'DIVING');
  assert.strictEqual(api.normState('IN FLIGHT'), 'DIVING');
  assert.strictEqual(api.normState('SURFACED'), 'SURFACED');
  assert.strictEqual(api.normState('DONE'), 'SURFACED');
  assert.strictEqual(api.normState('STALE'), 'STALE');
  assert.strictEqual(api.normState('not-a-state'), 'QUEUED');
  assert.strictEqual(api.normState(null), 'QUEUED');
});

check('formatClock positive, negative, null and days', function () {
  assert.strictEqual(api.formatClock(90000), 'T\u221200:01:30');
  assert.strictEqual(api.formatClock(-1000), 'T+00:00:01');
  assert.strictEqual(api.formatClock(null), 'T\u2212--:--:--');
  assert.strictEqual(api.formatClock(90061000), 'T\u22121d 01:01:01');
});

check('formatDuration compact budgets', function () {
  assert.strictEqual(api.formatDuration(5400), '1 h 30 min');
  assert.strictEqual(api.formatDuration(7200), '2 h');
  assert.strictEqual(api.formatDuration(2700), '45 min');
  assert.strictEqual(api.formatDuration(90), '1 min 30 s');
  assert.strictEqual(api.formatDuration(0), '0 s');
  assert.strictEqual(api.formatDuration(null), null);
  assert.strictEqual(api.formatDuration(-5), null);
});

check('stageTimeParts shows budget for queued, conditional and surfaced stages', function () {
  var queued = { id: 'p2-digitalis-overlay', durationSeconds: 7200, state: 'QUEUED', _targetMs: null };
  var q = api.stageTimeParts(queued, 'QUEUED');
  assert.strictEqual(q.live, false);
  assert.strictEqual(q.label, 'Budget');
  assert.strictEqual(q.value, '2 h');
  assert.strictEqual(q.text, 'Budget 2 h');

  // A target on a queued conditional stage must never become a countdown.
  var withTarget = { id: 'p2-frame-gate', durationSeconds: 7200, state: 'QUEUED', _targetMs: Date.now() + 60000 };
  var wt = api.stageTimeParts(withTarget, 'QUEUED');
  assert.strictEqual(wt.live, false);
  assert.strictEqual(wt.value, '2 h');

  var surfaced = { id: 'p2-a37-image-audit', durationSeconds: 5400, state: 'SURFACED', _targetMs: Date.now() + 60000 };
  var s = api.stageTimeParts(surfaced, 'SURFACED');
  assert.strictEqual(s.live, false);
  assert.strictEqual(s.value, '1 h 30 min');
});

check('stageTimeParts live clock only for COUNTING/DIVING with a target', function () {
  var now = 1000000;
  var counting = { id: 'p2-frame-gate', durationSeconds: 7200, state: 'COUNTING', _targetMs: now + 90000 };
  var c = api.stageTimeParts(counting, 'COUNTING', now);
  assert.strictEqual(c.live, true);
  assert.strictEqual(c.label, 'starts in');
  assert.strictEqual(c.value, 'T\u221200:01:30');

  var diving = { id: 'p2-frame-gate', durationSeconds: 7200, state: 'DIVING', _targetMs: now + 120000 };
  var d = api.stageTimeParts(diving, 'DIVING', now);
  assert.strictEqual(d.live, true);
  assert.strictEqual(d.label, 'time box left');
  assert.strictEqual(d.value, 'T\u221200:02:00');

  // Active without a target falls back to the budget, not a fake clock.
  var noTarget = { id: 'p2-a37-image-audit', durationSeconds: 5400, state: 'DIVING', _targetMs: null };
  var nt = api.stageTimeParts(noTarget, 'DIVING', now);
  assert.strictEqual(nt.live, false);
  assert.strictEqual(nt.value, '1 h 30 min');
});

check('stageTimeHtml renders budget text and a tickable live clock', function () {
  var now = 1000000;
  var budget = api.stageTimeHtml({ id: 'p2-digitalis-overlay', durationSeconds: 7200, state: 'QUEUED', _targetMs: null }, 'QUEUED', now);
  assert.ok(budget.indexOf('class="stage-time"') !== -1, 'no stage-time');
  assert.ok(budget.indexOf('Budget') !== -1, 'no budget label');
  assert.ok(budget.indexOf('2 h') !== -1, 'no budget value');
  assert.ok(budget.indexOf('data-stage-clock') === -1, 'queued stage must not have a live clock');

  var live = api.stageTimeHtml({ id: 'p2-frame-gate', durationSeconds: 7200, state: 'COUNTING', _targetMs: now + 90000 }, 'COUNTING', now);
  assert.ok(live.indexOf('class="stage-time stage-countdown is-counting"') !== -1, 'no live class');
  assert.ok(live.indexOf('data-stage-clock="p2-frame-gate"') !== -1, 'no tick hook');
  assert.ok(live.indexOf('starts in') !== -1, 'no live label');
  assert.ok(live.indexOf('T\u221200:01:30') !== -1, 'no live clock');

  var escaped = api.stageTimeHtml({ id: 'a"b', durationSeconds: 60, state: 'DIVING', _targetMs: now + 1000 }, 'DIVING', now);
  assert.ok(escaped.indexOf('data-stage-clock="a&quot;b"') !== -1, 'id not escaped');
});

check('pickHero priority: DIVING, then nearest COUNTING, then nearest target, then first', function () {
  var now = Date.now();

  var a = ev('queued', 'QUEUED', now + 1000);
  var b = ev('diving', 'DIVING', now + 60000);
  assert.strictEqual(api.pickHero([a, b]).id, 'diving');

  var c1 = ev('count-far', 'COUNTING', now + 20000);
  var c2 = ev('count-near', 'COUNTING', now + 2000);
  assert.strictEqual(api.pickHero([c1, c2, a]).id, 'count-near');

  var t1 = ev('target-far', 'QUEUED', now + 30000);
  var t2 = ev('target-near', 'QUEUED', now + 4000);
  var surf = ev('surf-near', 'SURFACED', now + 100);
  assert.strictEqual(api.pickHero([t1, surf, t2]).id, 'target-near');

  var idle1 = ev('first', 'QUEUED', null);
  var idle2 = ev('second', 'QUEUED', null);
  assert.strictEqual(api.pickHero([idle1, idle2]).id, 'first');

  var quietA = ev('old-surfaced', 'SURFACED', null);
  var quietB = Object.assign(ev('featured-surfaced', 'SURFACED', null), { featured: true });
  var quietC = ev('queued', 'QUEUED', null);
  assert.strictEqual(api.pickHero([quietA, quietC, quietB]).id, 'featured-surfaced');
  assert.strictEqual(api.pickHero([quietA, quietB, b]).id, 'diving');
});

check('dockQuiet for queued plus surfaced, false for active states or live target', function () {
  var now = Date.now();
  assert.strictEqual(api.dockQuiet([
    ev('q1', 'QUEUED', null), ev('s1', 'SURFACED', null)
  ]), true);
  assert.strictEqual(api.dockQuiet([
    ev('q1', 'QUEUED', null), ev('d1', 'DIVING', now + 1000)
  ]), false);
  assert.strictEqual(api.dockQuiet([
    ev('c1', 'COUNTING', now + 5000)
  ]), false);
  assert.strictEqual(api.dockQuiet([
    ev('q1', 'QUEUED', now + 5000)
  ]), false);
});

check('mastheadLabel precedence', function () {
  assert.strictEqual(api.mastheadLabel(true, 'DIVING'), 'DOCK QUIET');
  assert.strictEqual(api.mastheadLabel(false, 'DIVING'), 'DIVE IN PROGRESS');
  assert.strictEqual(api.mastheadLabel(false, 'COUNTING'), 'COUNTING');
  assert.strictEqual(api.mastheadLabel(false, 'SURFACED'), 'SURFACED');
  assert.strictEqual(api.mastheadLabel(false, 'STALE'), 'STALE');
  assert.strictEqual(api.mastheadLabel(false, 'QUEUED'), 'QUEUED');
  assert.strictEqual(api.mastheadLabel(false, null), 'QUEUED');
});

check('safeFeed allowlist', function () {
  assert.strictEqual(api.safeFeed('./schedule.json'), './schedule.json');
  assert.strictEqual(api.safeFeed('./status.json'), './status.json');
  var rejected = [
    'https://x', 'http://x', '//evil', '../x', './../x',
    './a\\b', '', '/etc/passwd', 'schedule.json', './a//b'
  ];
  rejected.forEach(function (value) {
    assert.strictEqual(api.safeFeed(value), null, 'should reject ' + JSON.stringify(value));
  });
});

check('fromCanonical schema and event normalization', function () {
  var doc = {
    schema: 'dive-schedule/v1',
    generatedAt: '2026-12-15T09:00:00Z',
    source: 'zerosail-live-schedule',
    announcement: 'hello',
    events: [
      {
        id: 'A 1', label: 'Alpha', track: 'Part 2: Digitalis',
        target: '2026-12-15T09:05:00Z', tMinusSeconds: 60,
        durationSeconds: 90, state: 'IN FLIGHT', note: 'dive note'
      },
      { id: 'b2', label: 'Beta', track: 'Part 1', state: 'DONE', stale: true }
    ]
  };
  var got = api.fromCanonical(doc);
  assert.ok(got, 'fromCanonical returned null');
  assert.strictEqual(got.source, 'zerosail-live-schedule');
  assert.strictEqual(got.generatedAt, doc.generatedAt);
  // Countdown anchoring uses the same strict timestamp result.
  assert.strictEqual(got.docTimeMs, Date.parse('2026-12-15T09:00:00Z'));
  assert.strictEqual(got.announcement, 'hello');
  assert.strictEqual(got.events.length, 2);
  var e0 = got.events[0];
  assert.strictEqual(e0.id, 'a-1');
  assert.strictEqual(e0.state, 'DIVING');
  assert.strictEqual(e0.target, '2026-12-15T09:05:00Z');
  assert.strictEqual(e0.tMinusSeconds, 60);
  assert.strictEqual(e0.durationSeconds, 90);
  assert.strictEqual(e0.note, 'dive note');
  var e1 = got.events[1];
  assert.strictEqual(e1.state, 'STALE');
  assert.strictEqual(e1.stale, true);
  assert.strictEqual(e1.durationSeconds, null);
  assert.strictEqual(api.fromCanonical(null), null);
  // An impossible calendar date is rejected instead of normalized, so it
  // can never anchor a countdown, and the raw value is dropped.
  ['2026-02-30T00:00:00Z', '2026-04-31T00:00:00Z', '2026-02-29T00:00:00Z',
    '2026-12-22T24:00:00Z', '2026-12-22', 'not-a-date'].forEach(function (bad) {
    var parsed = api.fromCanonical({ generatedAt: bad, events: [] });
    assert.strictEqual(parsed.docTimeMs, null, bad);
    assert.strictEqual(parsed.generatedAt, null, bad);
  });
  // A leap day and timezone offsets are valid anchors.
  assert.strictEqual(
    api.fromCanonical({ generatedAt: '2024-02-29T00:00:00Z', events: [] }).docTimeMs,
    Date.parse('2024-02-29T00:00:00Z'));
  assert.strictEqual(
    api.fromCanonical({ generatedAt: '2026-12-15T14:30:00+05:30', events: [] }).docTimeMs,
    Date.parse('2026-12-15T09:00:00Z'));
});

check('countdown targets use strict validation with T-minus fallback', function () {
  var anchor = Date.parse('2026-12-22T15:00:00Z');
  // A valid absolute target always wins.
  assert.strictEqual(
    api.resolveTargetMs({ target: '2026-12-22T16:00:00Z', tMinusSeconds: 60 }, anchor),
    Date.parse('2026-12-22T16:00:00Z'));
  // Impossible calendar dates never override the relative countdown.
  ['2026-02-30T00:00:00Z', '2026-04-31T00:00:00Z', '2026-02-29T00:00:00Z',
    '2026-12-22T24:00:00Z', '2026-12-22T15:00:00-00:00', 'not-a-date'].forEach(function (bad) {
    assert.strictEqual(api.resolveTargetMs({ target: bad, tMinusSeconds: 60 }, anchor),
      anchor + 60000, bad);
  });
  // No relative value: no countdown at all.
  assert.strictEqual(
    api.resolveTargetMs({ target: '2026-02-30T00:00:00Z', tMinusSeconds: null }, anchor), null);
  assert.strictEqual(api.resolveTargetMs({ target: null, tMinusSeconds: null }, anchor), null);
  // Offset targets are valid and take precedence as well.
  assert.strictEqual(
    api.resolveTargetMs({ target: '2026-12-22T21:00:00+05:30', tMinusSeconds: 60 }, anchor),
    Date.parse('2026-12-22T15:30:00Z'));
});

check('normalizeEvent keeps dive log date, outcome and summary', function () {
  var full = api.normalizeEvent({
    id: 'log-1', label: 'Log one', track: 'Part 1: ZEROSAIL', state: 'SURFACED',
    date: '2026-12-14', outcome: 'SCREENING PROMOTE smp6',
    summary: '8 vs 6 CPUs: 6 stayed', note: 'note'
  });
  assert.strictEqual(full.date, '2026-12-14');
  assert.strictEqual(full.outcome, 'SCREENING PROMOTE smp6');
  assert.strictEqual(full.summary, '8 vs 6 CPUs: 6 stayed');
  var bare = api.normalizeEvent({ id: 'log-2', label: 'Log two', state: 'SURFACED' });
  assert.strictEqual(bare.date, '');
  assert.strictEqual(bare.outcome, '');
  assert.strictEqual(bare.summary, '');
});

check('diveLogItemHtml renders summary, date, outcome and escaped copy', function () {
  var html = api.diveLogItemHtml({
    track: 'Part 1 & ZEROSAIL', label: '<b>Dive</b>',
    summary: 'Gate fail <50 ms', date: '2026-12-14', outcome: 'STOP at smp6', note: 'a & b'
  });
  assert.ok(html.indexOf('class="dive-log-item"') !== -1, 'no dive-log-item');
  assert.ok(html.indexOf('class="dive-log-summary">Gate fail &lt;50 ms<') !== -1, 'summary missing/unescaped');
  assert.ok(html.indexOf('class="dive-log-date">2026-12-14<') !== -1, 'date missing');
  assert.ok(html.indexOf('class="dive-log-outcome">STOP at smp6<') !== -1, 'outcome missing');
  assert.ok(html.indexOf('class="dive-log-note">a &amp; b<') !== -1, 'note not escaped');
  assert.ok(html.indexOf('&lt;b&gt;Dive&lt;/b&gt;') !== -1, 'label not escaped');
  assert.ok(html.indexOf('<b>') === -1, 'raw HTML leaked');
  var plain = api.diveLogItemHtml({ track: 'none', label: 'Plain', note: '' });
  assert.ok(plain.indexOf('dive-log-meta') === -1, 'empty meta should be omitted');
  assert.ok(plain.indexOf('dive-log-summary') === -1, 'empty summary should be omitted');
});

check('sortDiveLog filters surfaced and sorts by Part order', function () {
  assert.strictEqual(api.partRank('Part 1: ZEROSAIL'), 0);
  assert.strictEqual(api.partRank('Part 1.5: Serein'), 1);
  assert.strictEqual(api.partRank('Part 2: Digitalis'), 2);
  assert.strictEqual(api.partRank('Part 2.5'), 3);
  assert.strictEqual(api.partRank('Other'), 4);
  var events = [
    { id: 'p2', track: 'Part 2: Digitalis', state: 'SURFACED' },
    { id: 'queued', track: 'Part 1: ZEROSAIL', state: 'QUEUED' },
    { id: 'p15a', track: 'Part 1.5: Serein', state: 'SURFACED' },
    { id: 'p1a', track: 'Part 1: ZEROSAIL', state: 'SURFACED' },
    { id: 'p1b', track: 'Part 1: ZEROSAIL', state: 'SURFACED' },
    { id: 'p15b', track: 'Part 1.5: Serein', state: 'SURFACED' }
  ];
  var got = api.sortDiveLog(events).map(function (e) { return e.id; });
  assert.deepStrictEqual(got, ['p1a', 'p1b', 'p15a', 'p15b', 'p2']);
});

check('rowFor only renders a countdown for active rows with a real target', function () {
  var now = Date.now();
  var queued = api.rowFor({ label: 'Stage 2: switch on Digitalis', track: 'Part 2: Digitalis', state: 'QUEUED', _targetMs: null }, 1);
  assert.ok(queued.indexOf('role="row"') !== -1, 'no row role');
  assert.ok(queued.indexOf('role="cell"') !== -1, 'no cell role');
  assert.ok(queued.indexOf('flight-tminus') === -1, 'inactive row must not render a countdown');
  assert.ok(queued.indexOf('STANDBY') === -1, 'inactive row must not render STANDBY');
  assert.strictEqual((queued.match(/role="cell"/g) || []).length, 3, 'expected 3 cells');

  var live = api.rowFor({ label: 'Dive', track: 'Part 2: Digitalis', state: 'DIVING', _targetMs: now + 90000 }, 2);
  assert.ok(live.indexOf('class="flight-tminus"') !== -1, 'active row missing countdown');
  assert.ok(live.indexOf('T\u2212') !== -1, 'active row countdown not formatted');
  assert.ok(live.indexOf('DIVING') !== -1, 'active row missing state label');

  var divingNoTarget = api.rowFor({ label: 'Dive', track: 'Part 2: Digitalis', state: 'DIVING', _targetMs: null }, 3);
  assert.ok(divingNoTarget.indexOf('flight-tminus') === -1, 'no target must not render a timer');
  assert.ok(divingNoTarget.indexOf('DIVING') !== -1, 'diving label missing');
});

check('heroClockText shows DIVING (not STANDBY) for an active dive without a timer', function () {
  var now = 1000000;
  assert.strictEqual(api.heroClockText(true, { state: 'DIVING', _targetMs: null }, null), 'DOCK QUIET');
  assert.strictEqual(api.heroClockText(false, { state: 'DIVING', _targetMs: null }, null), 'DIVING');
  assert.strictEqual(api.heroClockText(false, { state: 'COUNTING', _targetMs: null }, null), 'COUNTING');
  assert.strictEqual(api.heroClockText(false, { state: 'DIVING', _targetMs: now + 90000 }, 90000), 'T\u221200:01:30');
  assert.strictEqual(api.heroClockText(false, { state: 'SURFACED', _targetMs: null }, null), 'SURFACED');
  assert.strictEqual(api.heroClockText(false, { state: 'STALE', _targetMs: null }, null), 'STALE');
  assert.strictEqual(api.heroClockText(false, { state: 'QUEUED', _targetMs: null }, null), 'STANDBY');
});

check('currentStageText picks active, then latest surfaced, then first queued', function () {
  var p2 = [
    { id: 'p2-a37-image-audit', label: 'Stage 1: try Android 17 with FGO', track: 'Part 2: Digitalis', state: 'SURFACED' },
    { id: 'p2-digitalis-overlay', label: 'Stage 2: switch on Digitalis', track: 'Part 2: Digitalis', state: 'SURFACED' },
    { id: 'p2-frame-gate', label: 'Stage 3: measure battle frame times', track: 'Part 2: Digitalis', state: 'QUEUED' }
  ];
  assert.strictEqual(api.currentStageText(p2), 'Part 2, Stage 2');
  var diving = p2.map(function (e) { return Object.assign({}, e); });
  diving[2].state = 'DIVING';
  assert.strictEqual(api.currentStageText(diving), 'Part 2, Stage 3');
  var queued = p2.map(function (e) { return Object.assign({}, e); });
  queued[0].state = 'QUEUED';
  queued[1].state = 'QUEUED';
  assert.strictEqual(api.currentStageText(queued), 'Part 2, Stage 1');
  assert.strictEqual(api.currentStageText([]), 'Part 2, Stage 1');
});

check('canonical schedule has 3 Part 2 stages and picks Stage 3 as hero', function () {
  var doc = require('./schedule.json');
  var parsed = api.fromCanonical(doc);
  var p2Ids = parsed.events.filter(function (e) {
    return e.id.indexOf('p2-') === 0;
  }).map(function (e) { return e.id; });
  assert.deepStrictEqual(p2Ids, ['p2-a37-image-audit', 'p2-digitalis-overlay', 'p2-frame-gate']);
  assert.deepStrictEqual(doc.events.filter(function (e) { return e.featured === true; }).map(function (e) { return e.id; }),
    ['p2-frame-gate']);
  var stage3 = parsed.events.filter(function (e) { return e.id === 'p2-frame-gate'; })[0];
  assert.strictEqual(stage3.label, 'Stage 3: measure battle frame times');
  assert.strictEqual(stage3.state, 'SURFACED');
  assert.strictEqual(stage3.durationSeconds, 7200);
  var hero = api.pickHero(parsed.events);
  assert.strictEqual(hero.id, 'p2-frame-gate');
  assert.strictEqual(hero.label, 'Stage 3: measure battle frame times');
  assert.strictEqual(hero.state, 'SURFACED');
  assert.strictEqual(hero.featured, true);
  assert.strictEqual(api.currentStageText(parsed.events), 'Part 2, Stage 3');
});

check('nextPollDelay backs off when quiet and keeps fast rate when active', function () {
  var now = Date.now();
  var quiet = [{ id: 'q', label: 'q', state: 'QUEUED', _targetMs: null }, { id: 's', label: 's', state: 'SURFACED', _targetMs: null }];
  var active = [{ id: 'd', label: 'd', state: 'DIVING', _targetMs: now + 60000 }];
  assert.strictEqual(api.nextPollDelay(quiet, { pollOverride: false, pollMs: 5000 }), 30000);
  assert.strictEqual(api.nextPollDelay(active, { pollOverride: false, pollMs: 5000 }), 5000);
  assert.strictEqual(api.nextPollDelay(quiet, { pollOverride: true, pollMs: 7000 }), 7000);
});

check('documentAgeText reports document age, not fetch time', function () {
  var now = Date.parse('2026-12-22T15:00:00Z');
  assert.strictEqual(api.documentAgeText('2026-12-16T03:12:07Z', now), '6 d old');
  assert.strictEqual(api.documentAgeText('2026-12-22T14:59:30Z', now), 'just now');
  assert.strictEqual(api.documentAgeText('2026-12-22T14:30:00Z', now), '30 min old');
  assert.strictEqual(api.documentAgeText('2026-12-22T10:00:00Z', now), '5 h old');
  assert.strictEqual(api.documentAgeText('not-a-date', now), null);
  assert.strictEqual(api.documentAgeText(null, now), null);
});

check('documentAgeText handles future timestamps explicitly', function () {
  var now = Date.parse('2026-12-22T15:00:00Z');
  // Far ahead, and a few seconds of clock skew: never "just now".
  assert.strictEqual(api.documentAgeText('2026-12-22T16:00:00Z', now), 'timestamp ahead');
  assert.strictEqual(api.documentAgeText('2026-12-22T15:00:05Z', now), 'timestamp ahead');
  // The boundary just behind "now" stays a normal age.
  assert.strictEqual(api.documentAgeText('2026-12-22T14:59:30Z', now), 'just now');
  assert.strictEqual(api.documentAgeText('2026-12-22T14:59:00Z', now), '1 min old');
});

check('strict ISO 8601 validation rejects impossible calendar dates', function () {
  var now = Date.parse('2026-12-22T15:00:00Z');
  // Valid timestamps (including offsets and fractions) parse to the same epoch.
  ['2026-12-22T15:00:00Z', '2026-12-22T15:00:00.250Z',
    '2026-12-22T20:30:00+05:30', '2026-12-22T07:00:00-08:00'].forEach(function (iso) {
    assert.strictEqual(api.parseIsoTimestamp(iso), Date.parse(iso), iso);
  });
  // Fractional seconds: only the first three digits count, never rounded
  // into the next second (the 2026-12-31 case must stay at .999).
  assert.strictEqual(api.parseIsoTimestamp('2026-12-22T15:00:00.2Z') % 1000, 200);
  assert.strictEqual(api.parseIsoTimestamp('2026-12-22T15:00:00.25Z') % 1000, 250);
  assert.strictEqual(api.parseIsoTimestamp('2026-12-22T15:00:00.123456Z') % 1000, 123);
  assert.strictEqual(api.parseIsoTimestamp('2026-12-31T23:59:59.999999999999999999Z'),
    Date.UTC(2026, 11, 31, 23, 59, 59, 999));
  assert.strictEqual(api.parseIsoTimestamp('2026-12-31T23:59:59.999999999999999999Z'),
    Date.parse('2026-12-31T23:59:59.999Z'));
  // Midnight and year boundaries.
  assert.strictEqual(api.parseIsoTimestamp('2026-12-22T00:00:00Z'), Date.UTC(2026, 11, 22));
  assert.strictEqual(api.parseIsoTimestamp('2026-12-31T23:59:59Z'), Date.UTC(2026, 11, 31, 23, 59, 59));
  assert.strictEqual(api.parseIsoTimestamp('2027-01-01T00:00:00Z'), Date.UTC(2027, 0, 1));
  assert.strictEqual(api.parseIsoTimestamp('2026-12-32T00:00:00Z'), null);
  // -00:00 is the unknown-offset form and is rejected; +00:00 is not.
  assert.strictEqual(api.parseIsoTimestamp('2026-12-22T15:00:00-00:00'), null);
  assert.strictEqual(api.parseIsoTimestamp('2026-12-22T15:00:00+00:00'),
    Date.parse('2026-12-22T15:00:00Z'));
  assert.strictEqual(api.parseIsoTimestamp('2026-12-22T15:00:00-08:00'),
    Date.parse('2026-12-22T15:00:00-08:00'));
  assert.strictEqual(api.parseIsoTimestamp('2026-12-22T15:00:00+05:30'),
    Date.parse('2026-12-22T15:00:00+05:30'));
  // Month lengths and leap years are checked against the real calendar.
  assert.ok(api.parseIsoTimestamp('2026-02-28T00:00:00Z') !== null, 'February 28');
  assert.ok(api.parseIsoTimestamp('2024-02-29T00:00:00Z') !== null, 'leap February 29');
  assert.ok(api.parseIsoTimestamp('2000-02-29T00:00:00Z') !== null, '2000 leap February 29');
  [
    '2026-02-29T00:00:00Z',   // not a leap year
    '2100-02-29T00:00:00Z',   // century, not a leap year
    '2026-02-30T00:00:00Z',
    '2026-04-31T00:00:00Z',
    '2026-13-01T00:00:00Z',   // invalid month
    '2026-00-10T00:00:00Z',
    '2026-01-00T00:00:00Z',   // invalid day
    '2026-01-32T00:00:00Z',
    '2026-12-22T24:00:00Z',   // invalid time components
    '2026-12-22T15:60:00Z',
    '2026-12-22T15:00:60Z',
    '2026-12-22T15:00:00+24:00', // invalid offset
    '2026-12-22T15:00:00-00:00', // unknown offset
    'not-a-date',              // non-ISO input
    'Dec 22 2026 15:00:00Z',
    '2026/12/22T15:00:00Z',
    '2026-12-22',              // date only
    '2026-12-22T15:00:00'      // no timezone
  ].forEach(function (bad) {
    assert.strictEqual(api.parseIsoTimestamp(bad), null, bad);
  });
  assert.strictEqual(api.parseIsoTimestamp(null), null);
  assert.strictEqual(api.parseIsoTimestamp(undefined), null);
  assert.strictEqual(api.parseIsoTimestamp(1797951600000), null);
  // Impossible dates behave exactly like missing ones for the age text.
  ['2026-02-30T00:00:00Z', '2026-04-31T00:00:00Z', '2026-02-29T00:00:00Z',
    '2026-12-22', '2026-12-22T15:00:00-00:00', 'not-a-date'].forEach(function (bad) {
    assert.strictEqual(api.documentAgeText(bad, now), null, bad);
  });
  assert.strictEqual(api.documentAgeText(undefined, now), null);
  // Leap day and offset timestamps stay valid for the age text.
  assert.strictEqual(
    api.documentAgeText('2024-02-29T15:00:00Z', Date.parse('2024-03-01T15:00:00Z')),
    '24 h old');
  assert.strictEqual(api.documentAgeText('2026-12-22T20:30:00+05:30', now), 'just now');
});

check('updatedStamp covers missing, invalid, valid and future timestamps', function () {
  var now = Date.parse('2026-12-22T15:00:00Z');
  var checked = Date.parse('2026-12-22T14:59:55Z');
  var checkedIso = '2026-12-22T14:59:55.000Z';
  // Valid: document age is shown and the timestamp stays in the tooltip.
  var withDoc = api.updatedStamp('live', '2026-12-16T03:12:07Z', checked, now);
  assert.strictEqual(withDoc.text, 'schedule 6 d old');
  assert.strictEqual(withDoc.title,
    'Schedule document generatedAt: 2026-12-16T03:12:07Z; last checked ' + checkedIso);
  assert.strictEqual(withDoc.stale, false);
  // Missing: fetch time is labeled, and the tooltip still keeps it.
  var noDoc = api.updatedStamp('live', null, checked, now);
  assert.strictEqual(noDoc.text, 'checked 5s ago');
  assert.strictEqual(noDoc.title,
    'Schedule document has no valid generatedAt; last checked ' + checkedIso);
  // Invalid nonempty: treated exactly like missing, raw value never shown.
  var badDoc = api.updatedStamp('live', 'not-a-date', checked, now);
  assert.strictEqual(badDoc.text, 'checked 5s ago');
  assert.strictEqual(badDoc.title,
    'Schedule document has no valid generatedAt; last checked ' + checkedIso);
  assert.ok(badDoc.title.indexOf('not-a-date') === -1, 'invalid timestamp leaked into the tooltip');
  // Impossible calendar dates and malformed shapes: identical to missing,
  // and the raw value is never displayed.
  ['2026-02-30T00:00:00Z', '2026-04-31T00:00:00Z', '2026-02-29T00:00:00Z',
    '2100-02-29T00:00:00Z', '2026-12-22T24:00:00Z', '2026-12-22',
    '2026-12-22T15:00:00', '2026-12-22T15:00:00-00:00', '2026/12/22T15:00:00Z'].forEach(function (bad) {
    var stamp = api.updatedStamp('live', bad, checked, now);
    assert.strictEqual(stamp.text, 'checked 5s ago', bad);
    assert.strictEqual(stamp.title,
      'Schedule document has no valid generatedAt; last checked ' + checkedIso, bad);
    // The only allowed occurrence is inside the legitimate check timestamp.
    assert.ok(stamp.title.indexOf(bad) === -1 || checkedIso.indexOf(bad) !== -1,
      'invalid timestamp leaked: ' + bad);
  });
  // Leap day and offset timestamps are valid and stay in the tooltip.
  var leap = api.updatedStamp('live', '2024-02-29T14:30:00Z',
    Date.parse('2024-02-29T14:59:55Z'), Date.parse('2024-02-29T15:00:00Z'));
  assert.strictEqual(leap.text, 'schedule 30 min old');
  assert.strictEqual(leap.title,
    'Schedule document generatedAt: 2024-02-29T14:30:00Z; last checked 2024-02-29T14:59:55.000Z');
  var offset = api.updatedStamp('live', '2026-12-22T20:30:00+05:30', checked, now);
  assert.strictEqual(offset.text, 'schedule just now');
  assert.strictEqual(offset.title,
    'Schedule document generatedAt: 2026-12-22T20:30:00+05:30; last checked ' + checkedIso);
  // Future: reported explicitly, and it is a valid timestamp so it is kept.
  var future = api.updatedStamp('live', '2026-12-22T16:00:00Z', checked, now);
  assert.strictEqual(future.text, 'schedule timestamp ahead');
  assert.strictEqual(future.title,
    'Schedule document generatedAt: 2026-12-22T16:00:00Z; last checked ' + checkedIso);
  var demo = api.updatedStamp('demo', null, null, now);
  assert.strictEqual(demo.text, 'demo preview');
  assert.strictEqual(demo.title, null);
  var delayed = api.updatedStamp('delayed', null, null, now);
  assert.strictEqual(delayed.text, 'update delayed');
  assert.strictEqual(delayed.stale, true);
  var pending = api.updatedStamp('live', null, null, now);
  assert.strictEqual(pending.text, 'pending');
  assert.strictEqual(pending.title, null);
});

check('buildSyntheticDoc demo presets', function () {
  var base = api.buildSyntheticDoc('counting');
  assert.strictEqual(base.source, 'demo-preview');
  assert.strictEqual(base.events.length, 11);
  assert.deepStrictEqual(base.events.slice(0, 3).map(function (e) { return e.id; }),
    ['p2-a37-image-audit', 'p2-digitalis-overlay', 'p2-frame-gate']);
  assert.strictEqual(base.events[2].label, 'Stage 3: measure battle frame times');

  var counting = api.buildSyntheticDoc('counting');
  assert.strictEqual(counting.events[2].state, 'COUNTING');
  assert.ok(counting.events[2].target, 'counting target missing');
  assert.ok(!isNaN(Date.parse(counting.events[2].target)), 'counting target not ISO');
  assert.strictEqual(counting.events[3].state, 'QUEUED');

  var diving = api.buildSyntheticDoc('diving');
  assert.strictEqual(diving.events[0].state, 'SURFACED');
  assert.strictEqual(diving.events[1].state, 'SURFACED');
  assert.strictEqual(diving.events[2].state, 'DIVING');
  assert.strictEqual(diving.events[3].state, 'QUEUED');
  assert.ok(diving.events[2].durationSeconds > 0);
  assert.ok(!isNaN(Date.parse(diving.events[2].target)), 'diving target not ISO');

  var surfaced = api.buildSyntheticDoc('surfaced');
  for (var i = 0; i < 3; i++) {
    assert.strictEqual(surfaced.events[i].state, 'SURFACED', 'stage ' + (i + 1));
  }
  assert.strictEqual(surfaced.events[3].state, 'QUEUED');
  for (var j = 4; j < 11; j++) {
    assert.strictEqual(surfaced.events[j].state, 'SURFACED', 'log ' + j);
  }
  assert.strictEqual(surfaced.events[4].date, '2026-12-14 to 2026-12-15');
  assert.strictEqual(surfaced.events[5].outcome, 'GATE FAIL / NO-CLAIM');
});

console.log('-'.repeat(60));
console.log('Summary: ' + passed + '/' + (passed + failed) + ' passed, ' +
  failed + ' failed -> ' + (failed ? 'FAIL' : 'PASS'));
process.exit(failed ? 1 : 0);
