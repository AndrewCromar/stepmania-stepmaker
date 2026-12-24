#!/usr/bin/env python3
"""stepmaker: turn audio files into StepMania / Project OutFox songs.

    python3 stepmaker.py song.mp3 [more songs or folders...] [-o "Pack Name"]

Each song becomes a folder holding the audio (.ogg), a .sm file with five
dance-single difficulties, and cover art if the file had any.
Needs ffmpeg and numpy.
"""
import argparse
import json
import re
import shutil
import subprocess
import sys
import zlib
from concurrent.futures import ProcessPoolExecutor
from pathlib import Path

import numpy as np

SR = 44100
HOP = 256
WIN = 1024
FPS = SR / HOP
AUDIO_EXT = {".mp3", ".ogg", ".flac", ".wav", ".m4a", ".opus", ".aac", ".wma"}

L, D, U, R = range(4)


# ---------------------------------------------------------------- audio

def ffmpeg(*args, **kw):
    p = subprocess.run(["ffmpeg", "-v", "error", "-nostdin", "-y", *args],
                       capture_output=True, **kw)
    if p.returncode:
        raise RuntimeError(p.stderr.decode(errors="replace").strip() or "ffmpeg failed")
    return p.stdout


def decode(path):
    raw = ffmpeg("-i", str(path), "-map", "0:a:0", "-ac", "1", "-ar", str(SR), "-f", "f32le", "-")
    return np.frombuffer(raw, np.float32)


def decode_stereo(path):
    raw = ffmpeg("-i", str(path), "-map", "0:a:0", "-ac", "2", "-ar", str(SR), "-f", "f32le", "-")
    return np.frombuffer(raw, np.float32).reshape(-1, 2)


def read_tags(path):
    p = subprocess.run(["ffprobe", "-v", "error", "-show_format", "-show_streams",
                        "-of", "json", str(path)], capture_output=True)
    info = json.loads(p.stdout or b"{}")
    tags = {}
    for src in [*info.get("streams", []), info.get("format", {})]:
        tags.update({k.lower(): v for k, v in src.get("tags", {}).items()})
    title, artist = tags.get("title"), tags.get("artist")
    if not title:
        stem = re.sub(r"^\d+[\s._-]+", "", path.stem)
        if " - " in stem:
            a, title = stem.split(" - ", 1)
            artist = artist or a
        else:
            title = stem
    has_art = any(s.get("codec_type") == "video" for s in info.get("streams", []))
    return title.strip(), (artist or "Unknown artist").strip(), (tags.get("genre") or "").strip(), has_art


def onset_envelopes(x):
    """Spectral flux per frame: (full band, low band), plus loudness."""
    x = np.concatenate([np.zeros(WIN // 2, np.float32), x, np.zeros(WIN, np.float32)])
    n = (len(x) - WIN) // HOP
    window = np.hanning(WIN).astype(np.float32)
    freqs = np.fft.rfftfreq(WIN, 1 / SR)
    edges = np.concatenate([[0, 60, 120, 180, 250], np.geomspace(330, 16000, 28)])
    bands = [np.flatnonzero((freqs >= a) & (freqs < b)) for a, b in zip(edges, edges[1:])]
    bands = [b for b in bands if len(b)]
    n_low = sum(freqs[b[0]] < 180 for b in bands)
    spec = np.empty((n, len(bands)), np.float32)
    loud = np.empty(n, np.float32)
    frames = np.lib.stride_tricks.sliding_window_view(x, WIN)[::HOP][:n]
    for i in range(0, n, 4096):
        chunk = frames[i:i + 4096] * window
        mag = np.abs(np.fft.rfft(chunk, axis=1))
        loud[i:i + 4096] = np.sqrt((chunk ** 2).mean(axis=1))
        for j, b in enumerate(bands):
            spec[i:i + 4096, j] = mag[:, b[0]:b[-1] + 1].mean(axis=1)
    spec = np.log1p(spec * (30 / (np.percentile(spec, 99) + 1e-9)))
    lag = 2
    flux = np.zeros_like(spec)
    flux[lag:] = np.maximum(spec[lag:] - spec[:-lag], 0)

    def tidy(e):
        w = int(FPS * 0.5) | 1
        e = np.maximum(e - np.convolve(e, np.ones(w) / w, "same"), 0)
        return e / (np.percentile(e, 99.5) + 1e-9)

    return tidy(flux.mean(axis=1)), tidy(flux[:, :n_low].mean(axis=1)), loud


# ---------------------------------------------------------------- tempo

def comb(env, freqs):
    """|Fourier component| of env at each frequency in Hz."""
    t = np.arange(len(env)) / FPS
    return np.array([np.abs(np.dot(env, np.exp(-2j * np.pi * f * t))) for f in freqs])


def find_bpm(env, low, lo=85.0, hi=215.0):
    mix = env + 0.7 * low
    mix = mix - mix.mean()
    size = 1 << int(np.ceil(np.log2(len(mix) * 4)))
    spectrum = np.abs(np.fft.rfft(mix, size))

    def at(f):
        pos = np.asarray(f) * size / FPS
        i = pos.astype(int)
        return spectrum[i] + (spectrum[i + 1] - spectrum[i]) * (pos - i)

    bpms = np.arange(lo, hi, 0.05)
    f = bpms / 60
    score = at(f) + 0.6 * at(2 * f) + 0.4 * at(4 * f) + 0.3 * at(f / 2) + 0.3 * at(f / 4)
    score *= np.exp(-0.5 * (np.log2(bpms / 132) / 0.7) ** 2)
    best = bpms[score.argmax()]
    if best > 180:
        # Truly fast songs have a driving low end; otherwise it's half that.
        slow, fast = comb(low - low.mean(), [best / 120, best / 30])
        if fast < 2.5 * slow:
            best /= 2
    fine = np.arange(best - 0.3, best + 0.3, 0.004)
    s = comb(mix, fine / 60) + 0.6 * comb(mix, fine / 30)
    bpm = fine[s.argmax()]
    # Most produced music has a whole-number tempo; take it when it fits as well.
    near = round(bpm)
    if abs(near - bpm) < 0.15:
        s_near = comb(mix, [near / 60])[0] + 0.6 * comb(mix, [near / 30])[0]
        if s_near > 0.985 * s.max():
            bpm = float(near)
    return float(bpm)


def fold(env, period, nbins=96):
    """Average env over one period."""
    t = np.arange(len(env)) / FPS
    bins = ((t % period) / period * nbins).astype(int) % nbins
    return np.bincount(bins, env, nbins) / np.maximum(np.bincount(bins, minlength=nbins), 1)


def find_phase(env, low, period):
    """Time in [0, period) at which beats fall."""
    prof = fold(env, period) + 1.2 * fold(low, period)
    k = np.array([0.25, 0.5, 1, 0.5, 0.25])
    n = len(prof)
    smooth = sum(w * np.roll(prof, i - 2) for i, w in enumerate(k))
    c = int(smooth.argmax())
    idx = np.arange(c - 3, c + 4)
    w = np.maximum(prof[idx % n] - np.median(prof), 0) + 1e-9
    return float(((idx + 0.5) * w).sum() / w.sum() / n * period) % period


class Grid:
    """Maps beats to seconds. Handles a steady tempo with gentle drift."""

    def __init__(self, bpm, t0, knots=None):
        self.bpm, self.t0 = bpm, t0
        self.knots = knots  # (beats, deviations in seconds) or None

    def time(self, beat):
        beat = np.asarray(beat, float)
        t = self.t0 + beat * 60 / self.bpm
        if self.knots is not None:
            t = t + np.interp(beat, *self.knots)
        return t

    def sm_bpms(self, n_beats):
        if self.knots is None:
            return [(0.0, self.bpm)]
        b = np.arange(0, n_beats + 8)
        t = self.time(b)
        return [(float(x), float(60 / d)) for x, d in zip(b, np.diff(t))]


def measure_drift(env, low, bpm, t0, duration):
    """Track how far beats slide from a constant grid. Returns (beats, dev)."""
    period = 60 / bpm
    mix = env + low
    span = 16
    beats, devs, prev = [], [], 0.0
    offs = np.arange(-9, 10) / 64 * period
    for b in range(0, int((duration - t0) / period) - span, 8):
        times = t0 + (b + np.arange(span)) * period
        pos = ((times[:, None] + prev + offs[None, :]) * FPS)
        pos = np.clip(pos.round().astype(int), 0, len(mix) - 1)
        s = mix[pos].mean(axis=0)
        s = np.convolve(s, [0.25, 0.5, 1, 0.5, 0.25], "same")
        if s.max() > 1.6 * np.median(s) + 0.05:
            prev += float(offs[s.argmax()]) * 0.9
            beats.append(b + span / 2)
            devs.append(prev)
    return np.array(beats), np.array(devs)


def track_beats(env, low, bpm):
    """Beat times for songs whose tempo really changes."""
    mix = env + low
    n = len(mix)
    # Local tempo every second, as a smooth path that may jump at a cost.
    tempos = bpm * 2 ** np.linspace(-0.6, 0.6, 145)
    span = int(8 * FPS)
    t = np.arange(span) / FPS
    win = np.hanning(span)
    waves = [np.exp(-2j * np.pi * np.outer(tempos / 60 * k, t)) for k in (1, 2, 4)]
    padded = np.pad(mix, span // 2)
    rows = []
    for c in range(0, n, int(FPS)):
        seg = padded[c:c + span]
        seg = (seg - seg.mean()) * win
        v = sum(w * np.abs(q @ seg) for w, q in zip((1, 0.6, 0.4), waves))
        rows.append(v / (v.max() + 1e-9))
    rows = np.array(rows) * np.exp(-0.5 * (np.log2(tempos / bpm) / 0.5) ** 2)
    d = np.abs(np.arange(145)[:, None] - np.arange(145))
    cost = np.minimum(d * 0.06, 0.8)
    acc, back = rows[0], []
    for row in rows[1:]:
        m = acc[:, None] - cost
        back.append(m.argmax(axis=0))
        acc = m.max(axis=0) + row
    path = [int(acc.argmax())]
    for b in back[::-1]:
        path.append(int(b[path[-1]]))
    period = np.interp(np.arange(n), np.arange(len(path)) * int(FPS), 60 / tempos[path[::-1]] * FPS)
    # Best chain of beats at that tempo.
    hit = np.convolve(mix, [0.25, 0.5, 1, 0.5, 0.25], "same")
    hit = hit / (hit.std() + 1e-9)
    score, prev = hit.copy(), np.full(n, -1)
    for i in range(int(period.max() * 1.5) + 1, n):
        p = period[i]
        lag = np.arange(int(p * 0.7), int(p * 1.4) + 1)
        v = score[i - lag] - 60 * np.log2(lag / p) ** 2
        j = int(v.argmax())
        score[i] += v[j]
        prev[i] = i - lag[j]
    tail = n - int(period[-1])
    i = tail + int(score[tail:].argmax())
    beats = []
    while i >= 0:
        beats.append(i)
        i = int(prev[i])
    beats = np.array(beats[::-1]) / FPS
    # Iron out jitter with a short local line fit.
    k = np.arange(len(beats))
    out = beats.copy()
    for i in k:
        near = k[max(i - 3, 0):i + 4]
        out[i] = np.polyval(np.polyfit(near - i, beats[near], 1), 0)
    return out


def chord_change(x, when):
    """How much the harmony differs from the previous beat, for each beat."""
    size = 16384
    freqs = np.fft.rfftfreq(size, 1 / SR)
    use = np.flatnonzero((freqs > 80) & (freqs < 2000))
    pitch = np.round(12 * np.log2(freqs[use] / 440)).astype(int) % 12
    chroma = np.zeros((len(when) - 1, 12))
    for i, (a, b) in enumerate(zip(when, when[1:])):
        seg = x[max(int(a * SR), 0):max(int(b * SR), 0)][:size]
        if len(seg) > 1:
            mag = np.abs(np.fft.rfft(seg * np.hanning(len(seg)), size))[use]
            chroma[i] = np.bincount(pitch, mag, 12)
    chroma /= np.linalg.norm(chroma, axis=1, keepdims=True) + 1e-9
    out = np.zeros(len(chroma))
    out[1:] = 1 - (chroma[1:] * chroma[:-1]).sum(axis=1)
    return out


def on_beat(mix, times):
    c = (times * FPS).round().astype(int)
    c = c[(c > 12) & (c < len(mix) - 13)]
    good = []
    for i in range(0, len(c) - 15, 16):
        prof = mix[c[i:i + 16, None] + np.arange(-12, 13)].mean(axis=0)
        good.append(abs(int(prof.argmax()) - 12) <= 3 and prof.max() > 1.5 * np.median(prof))
    return float(np.mean(good)) if good else 0.0


def build_grid(x, env, low, duration, bpm=None, first_beat=None):
    fixed = bpm is not None
    bpm = bpm or find_bpm(env, low)
    period = 60 / bpm
    note = None
    if first_beat is not None:
        return Grid(bpm, first_beat), note
    # Averaged over the whole song this is accurate to a few ms.
    t0 = find_phase(env, low, period)
    knots = None
    beats, devs = measure_drift(env, low, bpm, t0, duration)
    if len(devs) > 4 and not fixed:
        # Extend the first and last trends so the song's ends stay in sync.
        ends = np.arange(-2, 0)
        beats = np.concatenate([beats[0] + 8 * ends, beats, beats[-1] - 8 * ends[::-1]])
        devs = np.concatenate([devs[0] + (devs[2] - devs[0]) / 2 * ends, devs,
                               devs[-1] - (devs[-1] - devs[-3]) / 2 * ends[::-1]])
        smooth = np.convolve(np.pad(devs, 1, "edge"), np.ones(3) / 3, "valid")
        # A steady run of drift means a hand-played or changing tempo.
        if np.percentile(smooth, 95) - np.percentile(smooth, 5) > 0.030:
            knots = (beats, smooth)
        # Only believe the drift if following it really lands on more hits.
        if knots is not None:
            b = np.arange(int((duration - t0) / period))
            hit = [sample(env + low, g.time(b), 0.012).mean()
                   for g in (Grid(bpm, t0), Grid(bpm, t0, knots))]
            if hit[1] < 1.1 * hit[0]:
                knots = None
        if knots is not None:
            note = "tempo drifts, so BPM changes were added; check the sync by ear"
    if not fixed:
        b = np.arange(int((duration - t0) / period))
        times = Grid(bpm, t0, knots).time(b)
        # Share of 16-beat stretches whose hits sit clearly on the beat.
        now = on_beat(env + low, times)
        if now < 0.85:
            found = track_beats(env, low, bpm)
            if len(found) > 32 and on_beat(env + low, found) > now + 0.1:
                k = np.arange(len(found))
                bpm = float(60 / np.median(np.diff(found)))
                period, t0 = 60 / bpm, float(found[0])
                beats, smooth = k, found - (t0 + k * period)
                knots = (beats, smooth)
                note = "tempo changes, so the beat was followed throughout; check the sync by ear"
    # Pick which beat of four starts the measure: chords change and the bass
    # hits there. (Overall loudness misleads: snares sit on beats 2 and 4.)
    grid = Grid(bpm, t0, knots)
    n = int((duration - t0) / period) - 1
    when = grid.time(np.arange(n + 1))
    change, bass = chord_change(x, when), sample(low, when[:n])
    score = [change[i::4].mean() / (change.mean() + 1e-9) + bass[i::4].mean() / (bass.mean() + 1e-9)
             for i in range(4)]
    down = int(np.argmax(score))
    if knots is not None:
        knots = (beats - down, smooth)
    return Grid(bpm, t0 + down * period, knots), note


def sample(env, times, tol=0.022):
    """Peak of env close to each time."""
    c = (np.asarray(times) * FPS).round().astype(int)
    r = int(tol * FPS)
    idx = np.clip(c[..., None] + np.arange(-r, r + 1), 0, len(env) - 1)
    return env[idx].max(axis=-1)


# ---------------------------------------------------------------- lead (vocals)

LEAD_HOP = 512
LEAD_WIN = 2048


def lead_line(stereo, isolated=False):
    """Follow the singer (or lead instrument when nobody sings).

    Returns per-frame onset strength, pitch in semitones and how clearly a
    pitch is sounding (0..1). Without an isolated vocal track, sound panned to
    the centre is favoured, which is where vocals are normally mixed.
    """
    n = max((len(stereo) - LEAD_WIN) // LEAD_HOP, 1)
    freqs = np.fft.rfftfreq(LEAD_WIN, 1 / SR)
    top = int(np.searchsorted(freqs, 5000))
    win = np.hanning(LEAD_WIN).astype(np.float32)
    pad = np.concatenate([np.zeros((LEAD_WIN // 2, 2), np.float32), stereo, np.zeros((LEAD_WIN, 2), np.float32)])
    f0 = 110 * 2 ** (np.arange(0, 36.01, 0.5) / 12)  # A2..A5
    sal = np.empty((n, len(f0)), np.float32)
    bands = np.empty((n, 20), np.float32)
    edges = np.searchsorted(freqs, np.geomspace(220, 5000, 21))
    idx = np.arange(n)[:, None] * LEAD_HOP + np.arange(LEAD_WIN)
    for i in range(0, n, 1024):
        seg = pad[idx[i:i + 1024]]
        a = np.fft.rfft(seg[..., 0] * win, axis=1)[:, :top]
        b = np.fft.rfft(seg[..., 1] * win, axis=1)[:, :top]
        mag = np.abs(a + b) / 2
        if not isolated:
            mag = mag * np.clip(1 - np.abs(a - b) / (np.abs(a) + np.abs(b) + 1e-9), 0, 1) ** 2
        for j, (p, q) in enumerate(zip(edges, edges[1:])):
            bands[i:i + 1024, j] = mag[:, p:max(q, p + 1)].mean(axis=1)
        comp = np.sqrt(mag)
        total = 0
        for h in range(1, 7):
            total = total + 0.82 ** (h - 1) * comp[:, np.clip(np.round(f0 * h * LEAD_WIN / SR).astype(int), 0, top - 1)]
        sal[i:i + 1024] = total
    # Best smooth path through the pitches: big leaps cost something.
    sal /= np.percentile(sal, 99) + 1e-9
    dist = np.abs(np.arange(len(f0))[:, None] - np.arange(len(f0)))
    cost = np.minimum(dist * 0.01, 0.12)
    acc, back = sal[0].copy(), np.zeros((n, len(f0)), np.int16)
    for t in range(1, n):
        m = acc[:, None] - cost
        back[t] = m.argmax(axis=0)
        acc = m[back[t], np.arange(len(f0))] + sal[t]
    path = np.empty(n, int)
    path[-1] = acc.argmax()
    for t in range(n - 1, 0, -1):
        path[t - 1] = back[t, path[t]]
    peak = sal[np.arange(n), path]
    clear = np.clip((peak - np.median(sal, axis=1)) * 2.5, 0, 1)
    level = bands.mean(axis=1)
    clear *= np.clip(level / (np.percentile(level, 80) + 1e-9) * 1.5, 0, 1)
    lb = np.log1p(bands * (20 / (np.percentile(bands, 99) + 1e-9)))
    flux = np.zeros(n)
    flux[2:] = np.maximum(lb[2:] - lb[:-2], 0).mean(axis=1)
    # A new sung note often shows as a pitch change without a volume attack.
    move = np.zeros(n)
    move[3:] = np.minimum(np.abs(path[3:] - path[:-3]), 6) / 6 * clear[3:]
    w = int(0.4 * SR / LEAD_HOP) | 1
    flux = np.maximum(flux - np.convolve(flux, np.ones(w) / w, "same"), 0)
    flux /= np.percentile(flux, 99) + 1e-9
    return np.clip(flux + 0.35 * move, 0, 1.5), path * 0.5, clear


def lead_rows(lead, times):
    """Lead onset, pitch and clarity at each grid row."""
    onset, pitch, clear = lead
    fps = SR / LEAD_HOP
    c = (times * fps).round().astype(int)
    look = lambda a, lo, hi: a[np.clip(c[:, None] + np.arange(lo, hi), 0, len(a) - 1)]
    return look(onset, -2, 3).max(axis=1), np.median(look(pitch, 1, 7), axis=1), look(clear, 0, 7).mean(axis=1)


# ---------------------------------------------------------------- structure

def find_repeats(x, grid, strength, lead_on, sub, n_meas):
    """For each measure, the earlier measure it repeats, or -1."""
    per = 4 * sub
    size = 16384
    freqs = np.fft.rfftfreq(size, 1 / SR)
    use = np.flatnonzero((freqs > 80) & (freqs < 2000))
    pitch = np.round(12 * np.log2(freqs[use] / 440)).astype(int) % 12
    when = grid.time(np.arange(n_meas * 4 + 1))
    chroma = np.zeros((n_meas * 4, 12))
    for i, (a, b) in enumerate(zip(when, when[1:])):
        seg = x[max(int(a * SR), 0):max(int(b * SR), 0)][:size]
        if len(seg) > 1:
            chroma[i] = np.bincount(pitch, np.abs(np.fft.rfft(seg * np.hanning(len(seg)), size))[use], 12)

    def unit(f):
        f = f - f.mean(axis=0)
        return f / (np.linalg.norm(f, axis=1, keepdims=True) + 1e-9)

    chroma = chroma / (np.linalg.norm(chroma, axis=1, keepdims=True) + 1e-9)
    f = np.hstack([1.2 * unit(chroma.reshape(n_meas, -1)), unit(strength[:n_meas * per].reshape(n_meas, per)),
                   0.8 * unit(lead_on[:n_meas * per].reshape(n_meas, per))])
    f /= np.linalg.norm(f, axis=1, keepdims=True) + 1e-9
    sim = f @ f.T
    # Judge runs of four measures, so one lucky match doesn't count.
    run = np.full((n_meas, n_meas), -1.0)
    for m in range(n_meas):
        for p in range(m):
            k = min(4, n_meas - m)
            run[m, p] = np.mean([sim[m + i, p + i] for i in range(k)])
    source = np.full(n_meas, -1)
    m = 4
    while m < n_meas:
        cand = run[m, :max(m - 3, 0)].copy()
        cand[(m - np.arange(len(cand))) % 4 != 0] -= 0.12  # songs repeat in fours
        p = int(cand.argmax())
        if cand[p] < 0.5:
            m += 1
            continue
        start = m
        while m < n_meas and p < m and sim[m, p] > 0.35:
            source[m] = source[p] if source[p] >= 0 else p
            m, p = m + 1, p + 1
        if m == start:
            m += 1
    return source


# ---------------------------------------------------------------- charts

# name, notes per second in a loud section, finest step (1 beat, 2 half, 4
# quarter beat), jumps per measure, share of long sung notes that become holds
LEVELS = [
    ("Beginner", 0.9, 1, 0.0, 0.5),
    ("Easy", 1.6, 1, 0.12, 0.7),
    ("Medium", 2.7, 2, 0.4, 0.8),
    ("Hard", 4.4, 4, 0.7, 0.8),
    ("Challenge", 6.6, 4, 0.9, 0.8),
]


def choose_rows(strength, lead_on, sung, energy, source, sub, nps, finest, bpm, first, last):
    """Pick which grid rows get a note. Returns a bool array."""
    per = 4 * sub
    n_meas = len(strength) // per
    on = np.zeros(len(strength), bool)
    pos = np.arange(per)
    allowed = np.ones(per, bool)
    if finest == 1:
        allowed = pos % sub == 0
    elif sub == 4 and (finest == 2 or 15 / bpm < 0.085):
        allowed = pos % 2 == 0  # sixteenths at very high tempo aren't playable
    pulse = np.where(pos == 0, 0.45, np.where(pos % sub == 0, 0.3, 0.0))
    if sub == 4:
        pulse = pulse + np.where(pos % 4 == 2, 0.1, 0)
    cap = nps * 240 / bpm
    for m in range(n_meas):
        s = slice(m * per, (m + 1) * per)
        if s.stop <= first or s.start > last:
            continue
        p = source[m]
        if p >= 0 and p * per >= first:
            on[s] = on[p * per:(p + 1) * per]
            continue
        # While someone sings, their rhythm leads and the drums fill in.
        v = sung[m]
        st = (1 - 0.6 * v) * strength[s] + 1.1 * v * lead_on[s]
        want = int(round(min(cap * (0.35 + 0.65 * energy[m]), allowed.sum())))
        score = np.where(allowed, st + pulse * (1 - 0.45 * v), -1)
        score[(st < 0.16) & (pos % sub != 0)] = -1  # off-beats need a sound behind them
        score[st < 0.05] = -1
        order = np.argsort(-score, kind="stable")[:want]
        on[s.start + order[score[order] > 0]] = True
    on[:max(first, 0)] = False
    on[last + 1:] = False
    return on


MIRROR = {L: R, R: L, U: U, D: D}


def assign_arrows(rows, strength, pitch, clear, source, sub, jumps_per_measure, hold_share, bpm, rng):
    """Alternate feet without crossing over. Arrows rise and fall with the
    melody, and repeated sections reuse their steps."""
    per = 4 * sub
    idx = np.flatnonzero(rows)
    if not len(idx):
        return {}
    gap_after = np.append(np.diff(idx), 99)
    gap_before = np.insert(np.diff(idx), 0, 99)
    beats = [i for i, r in enumerate(idx) if r % sub == 0 and min(gap_before[i], gap_after[i]) >= sub / 2]
    jumps = set()
    if beats and jumps_per_measure:
        accent = np.array([strength[idx[i]] + 0.3 * (idx[i] % per == 0) for i in beats])
        k = min(int(jumps_per_measure * len(np.unique(idx // per))), len(idx) // 4)
        jumps = {int(idx[beats[j]]) for j in np.argsort(-accent, kind="stable")[:k]}

    made = {}  # row -> (columns, foot); foot is None for jumps
    at = {0: L, 1: R}
    foot, prev_cols, prev_pitch, flip = 0, [], None, False
    history = []
    copying = False
    for i, r in enumerate(idx):
        r = int(r)
        m = r // per
        src = source[m] * per + r % per if source[m] >= 0 else -1
        cols = None
        if src in made:
            c0, f0 = made[src]
            if not copying or (i and source[idx[i - 1] // per] != source[m]
                               and source[idx[i - 1] // per] != source[m] - 1):
                # Start of a copied stretch: mirror it if that keeps feet alternating.
                flip = f0 is not None and f0 != foot
            c = [MIRROR[q] for q in c0] if flip else list(c0)
            f = None if f0 is None else (1 - f0 if flip else f0)
            if f is None or (f == foot and c[0] != at[1 - foot]):
                cols = c
        copying = cols is not None
        if cols is None and r in jumps:
            up = prev_pitch is not None and clear[r] > 0.25 and pitch[r] - prev_pitch
            pairs = [(L, R)] * 2 + ([(L, U), (U, R)] if up and up > 0 else [(L, D), (D, R)])
            cols = list(pairs[rng.integers(len(pairs))])
            if cols == prev_cols:
                cols = [L, R] if cols != [L, R] else [D, U]
            f = None
        elif cols is None:
            f = foot
            home = L if foot == 0 else R
            step = pitch[r] - prev_pitch if prev_pitch is not None and clear[r] > 0.25 else 0
            w = {home: 1.0, U: 0.8, D: 0.8}
            if step >= 1:
                w[U] *= 4
                w[D] *= 0.4
            elif step <= -1:
                w[D] *= 4
                w[U] *= 0.4
            else:
                w[home] *= 1.6
            for c in w:
                if c == at[1 - foot]:
                    w[c] = 0.0 if gap_before[i] < 2 * sub else 0.05
                w[c] *= 0.5 ** history[-4:].count(c)
            p = np.array(list(w.values())) ** 1.5
            cols = [list(w)[rng.choice(3, p=p / p.sum())]]
        if len(cols) == 2:
            f = None
            at = {0: cols[0], 1: cols[1]}
        else:
            at[f] = cols[0]
            foot = 1 - f
        if clear[r] > 0.25:
            prev_pitch = pitch[r]
        made[r] = (cols, f)
        prev_cols = cols
        history += cols

    # Holds go where the voice actually sustains into a gap.
    notes = {}
    cands = []
    long_gap = max(1.5 * sub, 0.65 * bpm / 60 * sub)
    for i, r in enumerate(idx):
        g = int(min(gap_after[i], per + 1))
        if gap_after[i] < 99 and g >= long_gap:
            cands.append((clear[r:r + g].mean(), int(r), g))
    keep = {r: g for q, r, g in sorted(cands, reverse=True)[:int(min(hold_share * len(cands), 0.15 * len(idx)))] if q > 0.3}
    for r, (cols, _) in made.items():
        for c in cols:
            if r in keep:
                notes.setdefault(r, []).append((c, "2"))
                notes.setdefault(r + keep[r] - max(sub // 2, 1), []).append((c, "3"))
            else:
                notes.setdefault(r, []).append((c, "1"))
    return notes


def meter(name, notes, grid, sub):
    rows = np.array(sorted(r for r, v in notes.items() if any(ch != "3" for _, ch in v)))
    if len(rows) < 2:
        return 1
    t = grid.time(rows / sub)
    peak = np.percentile([np.sum((t >= a) & (t < a + 5)) / 5 for a in t], 90)
    lo, hi = {"Beginner": (1, 2), "Easy": (2, 5), "Medium": (4, 8),
              "Hard": (6, 11), "Challenge": (8, 14)}[name]
    return int(np.clip(round(1.45 * peak + 0.7), lo, hi))


def notes_to_text(notes, sub):
    per = 4 * sub
    n_meas = (max(notes) // per + 1) if notes else 1
    out = []
    for m in range(n_meas):
        lines = []
        for r in range(m * per, (m + 1) * per):
            line = ["0"] * 4
            for c, ch in notes.get(r, []):
                line[c] = ch
            lines.append("".join(line))
        # StepMania wants 4, 8, 12, 16... rows; use the shortest that fits.
        for size in (4, 8, 12, 16):
            if per % size == 0 and all(l == "0000" for i, l in enumerate(lines) if i % (per // size)):
                lines = lines[::per // size]
                break
        out.append("\n".join(lines))
    return "\n,\n".join(out)


def make_charts(x, lead, env, low, loud, grid, duration, seed):
    n_beats = int((duration - grid.t0) * grid.bpm / 60) // 4 * 4
    beats = np.arange(n_beats)
    mix = np.minimum(np.maximum(env, 0.8 * low), 1.5)
    # Straight or swung? Compare energy a third and a quarter into the beat.
    straight = np.mean([sample(mix, grid.time(beats + f), 0.012).mean() for f in (0.25, 0.75)])
    trip = np.mean([sample(mix, grid.time(beats + f), 0.012).mean() for f in (1 / 3, 2 / 3)])
    half = sample(mix, grid.time(beats + 0.5), 0.012).mean()
    sub = 3 if trip > 1.4 * max(straight, half) else 4
    strength = sample(mix, grid.time(np.arange(n_beats * sub) / sub))
    # Loudness per measure, scaled 0..1 for this song.
    edges = np.clip((grid.time(np.arange(0, n_beats + 1, 4)) * FPS).astype(int), 0, len(loud))
    e = np.array([loud[a:b].mean() if b > a else 0 for a, b in zip(edges, edges[1:])])
    busy = strength.reshape(-1, 4 * sub).mean(axis=1)
    top = np.percentile(e, 90) + 1e-9
    energy = np.clip(0.5 * e / top + 0.5 * busy / (np.percentile(busy, 90) + 1e-9), 0, 1)
    # Give the player ~2 s before the first arrow and stop before the audio does.
    heard = np.flatnonzero((strength > 0.15) & np.repeat(e > 0.08 * top, 4 * sub))
    t_rows = grid.time(np.arange(len(strength)) / sub)
    first = int(np.searchsorted(t_rows, 2.0))
    last = int(np.searchsorted(t_rows, duration - 0.5)) - 1
    if len(heard):
        first, last = max(first, int(heard[0])), min(last, int(heard[-1]))
    lead_on, pitch, clear = lead_rows(lead, t_rows)
    n_meas = n_beats // 4
    sung = np.clip(clear.reshape(n_meas, -1).mean(axis=1) * 1.6, 0, 1)
    source = find_repeats(x, grid, strength, lead_on, sub, n_meas)
    charts = []
    for i, (name, nps, finest, jumps, holds) in enumerate(LEVELS):
        rng = np.random.default_rng([seed, i])
        rows = choose_rows(strength, lead_on, sung, energy, source, sub, nps, finest, grid.bpm, first, last)
        notes = assign_arrows(rows, strength, pitch, clear, source, sub, jumps, holds, grid.bpm, rng)
        charts.append((name, meter(name, notes, grid, sub), notes))
    return charts, sub, n_beats, energy


# ---------------------------------------------------------------- output

def sm_escape(s):
    return re.sub(r"([\\:;#])", r"\\\1", s.replace("\n", " "))


def safe_name(s):
    return re.sub(r'[\\/:*?"<>|\x00-\x1f]', "_", s).strip(" .")[:80] or "song"


def write_preview(ogg, grid, notes, sub, dest):
    """Song with a tick on every Hard-chart step, to judge sync by ear."""
    x = decode(ogg).copy() * 0.6
    t = np.arange(int(0.03 * SR)) / SR
    tick = (0.6 * np.sin(2 * np.pi * 1800 * t) * np.exp(-t * 160)).astype(np.float32)
    for r, v in notes.items():
        if any(ch != "3" for _, ch in v):
            a = int(grid.time(r / sub) * SR)
            if 0 <= a < len(x) - len(tick):
                x[a:a + len(tick)] += tick
    ffmpeg("-f", "f32le", "-ar", str(SR), "-ac", "1", "-i", "-", "-q:a", "4", str(dest),
           input=np.clip(x, -1, 1).astype(np.float32).tobytes())


def process(path, out_dir, args):
    title, artist, genre, has_art = read_tags(path)
    title, artist = args.title or title, args.artist or artist
    folder = out_dir / safe_name(f"{artist} - {title}" if artist != "Unknown artist" else title)
    sm_path = folder / "song.sm"
    if sm_path.exists() and not args.force:
        print(f"skip  {title}: already made (use --force to replace it and any edits)", flush=True)
        return
    folder.mkdir(parents=True, exist_ok=True)
    ogg = folder / "song.ogg"
    # Analyse the .ogg the game will play, so encoder padding can't shift the sync.
    ffmpeg("-i", str(path), "-map", "0:a:0", "-map_metadata", "-1", "-ar", str(SR), "-ac", "2",
           "-c:a", "libvorbis", "-q:a", "6", str(ogg))
    art = ""
    if has_art:
        try:
            ffmpeg("-i", str(path), "-map", "0:v:0", "-frames:v", "1", str(folder / "cover.png"))
            art = "cover.png"
        except RuntimeError:
            pass
    x = decode(ogg)
    duration = len(x) / SR
    if duration < 15:
        raise RuntimeError("audio is shorter than 15 seconds")
    env, low, loud = onset_envelopes(x)
    stem = args.vocals and args.vocals / f"{path.stem}.ogg"
    lead = lead_line(decode_stereo(stem if stem and stem.exists() else ogg), isolated=bool(stem and stem.exists()))
    grid, note = build_grid(x, env, low, duration, args.bpm, args.first_beat)
    grid.t0 += args.nudge / 1000
    charts, sub, n_beats, energy = make_charts(x, lead, env, low, loud, grid, duration, zlib.crc32(title.encode()))
    # Song-select clip: the loudest stretch of 8 measures, skipping the intro.
    run = np.convolve(energy, np.ones(8), "valid") if len(energy) > 8 else energy
    sample_start = float(grid.time(4 * int(run.argmax())))
    bpms = ",".join(f"{b:.3f}={v:.6f}" for b, v in grid.sm_bpms(n_beats))
    head = {
        "TITLE": sm_escape(title), "ARTIST": sm_escape(artist), "GENRE": sm_escape(genre), "CREDIT": "stepmania-stepmaker",
        "BANNER": art, "BACKGROUND": art, "MUSIC": "song.ogg",
        "OFFSET": f"{-grid.time(0):.6f}", "SAMPLESTART": f"{max(sample_start, 0):.3f}",
        "SAMPLELENGTH": "15.000", "SELECTABLE": "YES", "BPMS": bpms, "STOPS": "",
    }
    text = "".join(f"#{k}:{v};\n" for k, v in head.items())
    for name, lvl, notes in charts:
        text += (f"\n#NOTES:\n     dance-single:\n     stepmaker:\n     {name}:\n     {lvl}:\n"
                 f"     0,0,0,0,0:\n{notes_to_text(notes, sub)}\n;\n")
    sm_path.write_text(text, encoding="utf-8")
    if args.preview:
        write_preview(ogg, grid, charts[3][2], sub, out_dir / f"{folder.name} (preview).mp3")
    levels = " ".join(f"{n[:2]}{l}" for n, l, _ in charts)
    print(f"ok    {title}: {grid.bpm:.2f} BPM, first beat {float(grid.time(0)):.3f}s, levels {levels}"
          + (" (triplet feel)" if sub == 3 else "")
          + (f"\n      note: {note}" if note else ""), flush=True)


def main():
    ap = argparse.ArgumentParser(description="Turn audio files into StepMania / Project OutFox songs.")
    ap.add_argument("inputs", nargs="+", type=Path, help="audio files or folders of them")
    ap.add_argument("-o", "--out", type=Path, default=Path("My Songs"), help="pack folder; its name is the group shown in the game (default: 'My Songs')")
    ap.add_argument("--bpm", type=float, help="set the tempo if the guess is wrong (often half or double)")
    ap.add_argument("--first-beat", type=float, help="seconds at which the first measure starts")
    ap.add_argument("--nudge", type=float, default=0, help="shift all arrows by this many ms (positive = later)")
    ap.add_argument("--vocals", type=Path, help="folder of isolated vocal tracks named <song file name>.ogg")
    ap.add_argument("--title")
    ap.add_argument("--artist")
    ap.add_argument("--preview", action="store_true", help="also write an mp3 with a tick on each Hard step")
    ap.add_argument("-j", "--jobs", type=int, default=2, help="songs to work on at once (default: 2)")
    ap.add_argument("--force", action="store_true", help="overwrite songs already made")
    args = ap.parse_args()
    for tool in ("ffmpeg", "ffprobe"):
        if not shutil.which(tool):
            sys.exit(f"{tool} not found: install ffmpeg first (https://ffmpeg.org/download.html)")
    if args.bpm is not None and args.bpm <= 0:
        ap.error("--bpm must be above 0")
    files = []
    for p in args.inputs:
        if p.is_dir():
            files += sorted(f for f in p.rglob("*") if f.suffix.lower() in AUDIO_EXT)
        elif p.is_file():
            files.append(p)
        else:
            print(f"FAIL  {p}: no such file")
    if len(files) > 1 and (args.bpm or args.first_beat is not None or args.title):
        ap.error("--bpm, --first-beat and --title only make sense for one song at a time")
    failed = len(files) == 0
    with ProcessPoolExecutor(max_workers=max(args.jobs, 1)) as pool:
        for f, job in [(f, pool.submit(process, f, args.out, args)) for f in files]:
            try:
                job.result()
            except Exception as e:
                failed = True
                print(f"FAIL  {f.name}: {e}")
    sys.exit(failed)


if __name__ == "__main__":
    main()
