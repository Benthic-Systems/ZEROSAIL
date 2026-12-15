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
    'pillClassFor', 'stateClass', 'diveLogItemHtml', 'buildSyntheticDoc'].forEach(function (key) {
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
  var withTarget = { id: 'p2-fgo-dive', durationSeconds: 2700, state: 'QUEUED', _targetMs: Date.now() + 60000 };
  var wt = api.stageTimeParts(withTarget, 'QUEUED');
  assert.strictEqual(wt.live, false);
  assert.strictEqual(wt.value, '45 min');

  var surfaced = { id: 'p2-a37-image-audit', durationSeconds: 5400, state: 'SURFACED', _targetMs: Date.now() + 60000 };
  var s = api.stageTimeParts(surfaced, 'SURFACED');
  assert.strictEqual(s.live, false);
  assert.strictEqual(s.value, '1 h 30 min');
});

check('stageTimeParts live clock only for COUNTING/DIVING with a target', function () {
  var now = 1000000;
  var counting = { id: 'p2-fgo-dive', durationSeconds: 2700, state: 'COUNTING', _targetMs: now + 90000 };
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

  var live = api.stageTimeHtml({ id: 'p2-fgo-dive', durationSeconds: 2700, state: 'COUNTING', _targetMs: now + 90000 }, 'COUNTING', now);
  assert.ok(live.indexOf('class="stage-time stage-countdown is-counting"') !== -1, 'no live class');
  assert.ok(live.indexOf('data-stage-clock="p2-fgo-dive"') !== -1, 'no tick hook');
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
});

check('normalizeEvent keeps dive log date and outcome', function () {
  var full = api.normalizeEvent({
    id: 'log-1', label: 'Log one', track: 'Part 1: ZEROSAIL', state: 'SURFACED',
    date: '2026-12-14', outcome: 'SCREENING PROMOTE smp6', note: 'note'
  });
  assert.strictEqual(full.date, '2026-12-14');
  assert.strictEqual(full.outcome, 'SCREENING PROMOTE smp6');
  var bare = api.normalizeEvent({ id: 'log-2', label: 'Log two', state: 'SURFACED' });
  assert.strictEqual(bare.date, '');
  assert.strictEqual(bare.outcome, '');
});

check('diveLogItemHtml renders date, outcome and escaped copy', function () {
  var html = api.diveLogItemHtml({
    track: 'Part 1 & ZEROSAIL', label: '<b>Dive</b>',
    date: '2026-12-14', outcome: 'STOP at smp6', note: 'a & b'
  });
  assert.ok(html.indexOf('class="dive-log-item"') !== -1, 'no dive-log-item');
  assert.ok(html.indexOf('class="dive-log-date">2026-12-14<') !== -1, 'date missing');
  assert.ok(html.indexOf('class="dive-log-outcome">STOP at smp6<') !== -1, 'outcome missing');
  assert.ok(html.indexOf('class="dive-log-note">a &amp; b<') !== -1, 'note not escaped');
  assert.ok(html.indexOf('&lt;b&gt;Dive&lt;/b&gt;') !== -1, 'label not escaped');
  assert.ok(html.indexOf('<b>') === -1, 'raw HTML leaked');
  var plain = api.diveLogItemHtml({ track: 'none', label: 'Plain', note: '' });
  assert.ok(plain.indexOf('dive-log-meta') === -1, 'empty meta should be omitted');
});

check('buildSyntheticDoc demo presets', function () {
  var counting = api.buildSyntheticDoc('counting');
  assert.strictEqual(counting.source, 'demo-preview');
  assert.strictEqual(counting.events.length, 12);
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
  for (var i = 0; i < 4; i++) {
    assert.strictEqual(surfaced.events[i].state, 'SURFACED', 'stage ' + (i + 1));
  }
  assert.strictEqual(surfaced.events[5].state, 'SURFACED');
  assert.strictEqual(surfaced.events[6].state, 'SURFACED');
  for (var j = 7; j < 12; j++) {
    assert.strictEqual(surfaced.events[j].state, 'SURFACED', 'log ' + j);
  }
  assert.strictEqual(surfaced.events[5].date, '2026-12-14 to 2026-12-15');
  assert.strictEqual(surfaced.events[6].outcome, 'GATE FAIL / NO-CLAIM');
});

console.log('-'.repeat(60));
console.log('Summary: ' + passed + '/' + (passed + failed) + ' passed, ' +
  failed + ' failed -> ' + (failed ? 'FAIL' : 'PASS'));
process.exit(failed ? 1 : 0);
