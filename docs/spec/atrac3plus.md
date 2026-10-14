# ATRAC3plus: container, bitstream and decoding, a prose specification

## Provenance

* **Date:** 2026-10-13
* **Written for:** Kumquat (a PSP emulator in Rust), spec author of a two-session clean room approved on 2026-10-13.
* **Statement:** Prose specification written from behavioural reading; contains no source code.
* **Primary reference:** FFmpeg n7.1, commit b08d7969c550a804a59511c7b83f2dd8cc0499b8 (LGPL-2.1). I read its behaviour in
  libavcodec/atrac.c, atrac.h, atrac3plus.c, atrac3plus.h, atrac3plus_data.h, atrac3plusdec.c and
  atrac3plusdsp.c. For transform sign and scale conventions I also read libavutil/tx.h and tx_template.c. For
  the container I read libavformat/riff.c, riffdec.c, wavdec.c, oma.c, oma.h, omadec.c and mpeg.c/mpeg.h.
* **Public prose consulted:**
  * multimedia.cx wiki, "PSMF" page (rev. 12125).
  * Doom9 forum thread 182936, "ATRAC3Plus .WAV files: how to unbork them", which contains a hex dump of an at3tool file.
  * FFmpeg-devel list messages: 2014-11 "[DISCUSSION] Atrac3+ streams inside PSMF"; 2017-12-22, M. Poliakovski,
    "mpeg: add experimental support for PSMF audio"; 2018-01-05, M. De Meo, the reposted series. I used their prose
    descriptions only.
  * FFmpeg trac #3233.
  * VLC commit "demux: ps: handle PSP PSMF" (2017-03), read only as a prose description.
  * The general Microsoft RIFF/WAVE `smpl` chunk definition.
* **Not consulted:** No PSP emulator source of any kind, and no Sony SDK material.
* **Python models:** Every worked example was computed by a Python model I wrote myself from this document, run
  with `python -I`. The model lives in the session scratchpad and is not part of this deliverable.
* **Companion files:** `atrac3plus-tables.md` (all large tables and every prefix codebook) and `psmf-audio.md`.

Every fact carries a source tag:

| Tag | Meaning |
|---|---|
| [FF] | Behaviour of the FFmpeg n7.1 reference named above |
| [D9] | Doom9 thread hex dump |
| [ML] | FFmpeg-devel mailing-list prose (2014/2017/2018) |
| [MW] | multimedia.cx wiki |
| [VLC] | VLC commit description |
| [RIFF] | Standard RIFF/WAVE chunk definitions |
| [CALC] | Derived or computed by me from tagged facts. Every [CALC] number was checked with my Python model. |
| UNKNOWN | Not covered by any permitted source. Determine by tracing the game. |

---

## 1. Conventions

* All bitstream fields are read **MSB-first**. The first field of a frame starts at bit 7 of byte 0. A field of n
  bits is an unsigned integer whose first-read bit is its most significant bit. A field of 0 bits reads nothing and
  has the value 0. [FF]
* "u(n)" in this document means "the next n-bit unsigned field".
* "sym(K)" means "the next symbol decoded with prefix codebook K" (codebooks are in tables file Part C).
* "sx_n(v)" means v read as an n-bit two's-complement number: if v ≥ 2^(n−1), it means v − 2^n.
* "a ⊕_m b" means (a + b) mod m, with the result in 0..m−1. All "modulo" updates in this codec wrap like this. [FF]
* bitlen(x) is the number of binary digits of x for x ≥ 1, and **bitlen(0) = 1**. [FF]
* Channel 0 is the "master" or reference channel of a stereo unit, and channel 1 is the "slave". Many fields of
  channel 1 are coded relative to channel 0, and channel 0 is always decoded first. [FF]
* Quant unit is shortened to **QU**. Subband means one of the 16 PQF bands of 128 spectral lines each.

---

## 2. Container: RIFF/WAVE (.at3) with WAVE_FORMAT_EXTENSIBLE

A PSP ATRAC3plus sound file is a RIFF/WAVE file. Its chunks are little-endian.

### 2.1 Chunk order

The usual order is `RIFF` size `WAVE`, then `fmt `, `fact`, optionally `smpl` (looping), optionally `LIST`, and finally
`data`. [D9][RIFF] Chunk bodies are padded to an even length, which is the RIFF rule. Readers should walk chunks by
size and not assume the order. The FFmpeg reader takes the first `fmt ` only and walks the rest by size. [FF]

### 2.2 The `fmt ` chunk (52 bytes of body)

Body offsets are relative to the first byte after the 8-byte chunk header. The size field is 0x34 = 52. [D9]

| Off | Size | Field | Value for AT3+ | Source |
|---:|---:|---|---|---|
| 0 | 2 | format tag | 0xFFFE (WAVE_FORMAT_EXTENSIBLE) | [D9][FF] |
| 2 | 2 | channels | 1 or 2 | [D9][FF] |
| 4 | 4 | sample rate | 44100 (PSP); the codec allows others, see §3.3 | [D9] |
| 8 | 4 | average bytes per second | block-align × rate / 2048, rounded to nearest (744 → 16021 in the sample file; 376 → 8096) | [D9][CALC] |
| 12 | 2 | block align | bytes per ATRAC3plus frame: 0x178 = 376 for Ridge Racer, 0x2E8 = 744 in the D9 sample | [D9][FF] |
| 14 | 2 | bits per sample | 0 in at3tool output | [D9] |
| 16 | 2 | extension size (cbSize) | 0x22 = 34 | [D9] |
| 18 | 2 | samples per block (stored in the "valid bits" slot) | 0x0800 = 2048 | [D9] |
| 20 | 4 | channel mask | 0x00000003 (FL+FR) in the stereo sample. The mono value is UNKNOWN (0x00000004, FC, would be the standard choice); do not depend on it | [D9] |
| 24 | 16 | sub-format GUID | bytes BF AA 23 E9 58 CB 71 44 A1 19 FF FA 01 E4 CE 62, i.e. {E923AABF-CB58-4471-A119-FFFA01E4CE62} | [FF][D9] |
| 40 | 2 | codec-specific: version | 0x0001 (bytes 01 00) | [D9] |
| 42 | 2 | codec-specific: **config word**, big-endian | bytes 28 5C in the D9 stereo sample; see §2.3 | [D9][ML][CALC] |
| 44 | 8 | codec-specific: reserved | all zero in the sample; meaning UNKNOWN | [D9] |

The decoder identifies AT3+ by the GUID. FFmpeg ignores the 12 codec-specific bytes completely. It takes the channel
count and the block align from the generic fields. [FF]

### 2.3 The config word (2 bytes, big-endian)

The same 16-bit word shows up in three places: in the AT3+ `fmt ` extension, as the last two of the three
codec-parameter bytes of an OMA/EA3 header, and in the 8-byte header in front of every PSMF audio frame
(`psmf-audio.md`). [ML][FF]

| Bits (15 = MSB) | Meaning |
|---|---|
| 15..13 | sample-rate index r: 0→32000, 1→44100, 2→48000, 3→88200, 4→96000, 5..7 invalid [FF] |
| 12..10 | channel-configuration id c (1..7, 0 invalid), see §3.4 [FF][ML] |
| 9..0 | frame-size code k. Frame bytes = 8·k + 8 [FF][ML] |

Worked example [CALC]:
* 0x285C = 0010 1000 0101 1100₂ gives r = 1 (44100), c = 2 (stereo), k = 92, so 8·92 + 8 = 744 bytes. That matches the
  D9 sample's block align.
* Ridge Racer (mono, 376 bytes) needs k = 46 and c = 1, so the word is 0x242E (bytes 24 2E). Check this against the
  game's file. The value is computed, not observed.

The implied bit rate is frame_bytes × 8 × rate / 2048 bit/s. [FF]

### 2.4 The `fact` chunk

* The first 32-bit word is the total number of decoded samples per channel. The D9 sample: 0x0090CC66 = 9,489,510
  samples, which at3tool reports as 215.18163 s at 44.1 kHz. [D9]
* AT3+ files written by Sony's tool carry **more** than the standard 4 bytes. The `fact` size is 8 for 44.1 kHz and 12
  for 48 kHz. In the D9 44.1 kHz stereo sample, the second word is 0x00000800 = 2048. [D9]
* What the second and third words mean is UNKNOWN from permitted sources. My hypothesis, unverified: the second
  word is the number of leading decoded samples to drop (encoder delay plus decoder start-up), and the optional third
  word is a further offset. One frame of 2048 samples is consistent with how much the decoder needs to "fill"
  its overlap state (§13 and §15). Determine by tracing the game: compare the sample count sceAtrac reports and the
  first non-silent sample position against these words.
* FFmpeg reads only the first word, as the stream duration. [FF]

### 2.5 The `smpl` chunk (looping)

This is the standard RIFF sampler chunk [RIFF]. Body layout, all 32-bit little-endian:

| Off | Field |
|---:|---|
| 0 | manufacturer |
| 4 | product |
| 8 | sample period (ns) |
| 12 | MIDI unity note |
| 16 | MIDI pitch fraction |
| 20 | SMPTE format |
| 24 | SMPTE offset |
| 28 | number of loop records L |
| 32 | sampler-data byte count |
| 36 | L loop records of 24 bytes each: cue id, type (0 = forward), start, end, fraction, play count (0 = infinite) |

* Loop start and end are sample positions. Standard RIFF treats end as inclusive. Whether the PSP counts these
  positions with or without the `fact` skip (§2.4), and whether end is inclusive, is UNKNOWN. Determine by tracing
  Ridge Racer's looping BGM: check where audio resumes after the wrap.
* FFmpeg does not read `smpl`. [FF]

### 2.6 The `data` chunk

The `data` chunk is a sequence of whole frames, each exactly block-align bytes. The frame count is data_size /
block-align. [FF][D9] Each frame decodes on its own given the decoder state. No frame header sits inside a WAV
frame. Bits left over after the frame's terminator are padding and are ignored. The reference consumes exactly
block-align bytes per frame. [FF]

### 2.7 Ridge Racer instance (stated in the request, then [CALC])

Ridge Racer is mono at 44.1 kHz with block align 376 and the extensible format with the AT3+ GUID. That gives one mono
channel unit per frame, 2048 samples per frame, about 64.77 kbit/s (376·8·44100/2048), and a config word of 0x242E
(expected; verify).

---

## 3. Frame layout

### 3.1 Samples per frame

Every frame yields **2048 samples per channel**. That is 16 subbands × 128 samples. [FF] The OMA demuxer's timestamps
advance by 2048 per frame, which agrees. [FF]

### 3.2 Bytes per frame at common rates

The frame size is any multiple of 8 bytes from 8 to 8192 (§2.3). The size does not depend on channel count: one frame
holds every channel. The nominal Sony rates map to sizes as below. Sizes are the nominal rate rounded up to a multiple
of 8 bytes [CALC]. The 376 and 744 rows are confirmed (the request, [D9]). The others are expected values to check
against real files.

| Nominal kbit/s | Bytes/frame | Hex | Size code k | Exact kbit/s at 44.1 kHz |
|---:|---:|---:|---:|---:|
| 48 | 280 | 0x118 | 34 | 48.23 |
| 64 | 376 | 0x178 | 46 | 64.77 |
| 96 | 560 | 0x230 | 69 | 96.47 |
| 128 | 744 | 0x2E8 | 92 | 128.17 |
| 160 | 936 | 0x3A8 | 116 | 161.24 |
| 192 | 1120 | 0x460 | 139 | 192.94 |
| 256 | 1488 | 0x5D0 | 185 | 256.33 |
| 320 | 1864 | 0x748 | 232 | 321.10 |
| 352 | 2048 | 0x800 | 255 | 352.80 |

### 3.3 Sample rate

The core decode does not depend on the sample rate. Rate only sets the output clock. [FF] PSP content is 44.1 kHz.

### 3.4 Channel units

A frame is a sequence of **channel units**. Each unit is MONO (codes one channel) or STEREO (codes two channels
jointly). [FF] The channel-configuration id fixes the expected sequence of units and where the decoded channels go
in the output: [FF]

| id | Channels | Unit sequence | Output order after mapping |
|---:|---:|---|---|
| 1 | 1 | MONO | C |
| 2 | 2 | STEREO | L R |
| 3 | 3 | STEREO, MONO | L R C |
| 4 | 4 | STEREO, MONO, MONO | L R C, back-centre |
| 5 | 6 | STEREO, MONO, STEREO, MONO | 5.1 |
| 6 | 7 | STEREO, MONO, STEREO, MONO, MONO | 6.1 |
| 7 | 8 | STEREO, MONO, STEREO, STEREO, MONO | 7.1 |

FFmpeg orders the multi-channel outputs as follows (unit channels listed in decode order, mapped to output slots):
* 6 ch: 0,1,2,4,5,3.
* 7 ch: 0,1,2,4,5,6,3.
* 8 ch: 0,1,2,4,5,6,7,3.

The LFE is decoded fourth and moved last. [FF] Only ids 1 and 2 matter for the PSP titles in scope.

Each unit owns all of its persistent state (§16). Units are decoded and synthesised independently. Nothing crosses
between units.

### 3.5 Top-level frame syntax [FF]

1. Read u(1). It **must be 0**. A 1 is an invalid frame.
2. Repeat the following while at least 2 bits remain in the frame:
   1. Read the unit type, u(2): 0 = MONO, 1 = STEREO, 2 = EXTENSION, 3 = TERMINATOR.
   2. TERMINATOR ends the frame.
   3. EXTENSION is not supported by the reference. Its contents are UNKNOWN (out of scope).
   4. A MONO or STEREO type must equal the next expected unit of the configuration (§3.4). A mismatch is an error.
   5. Decode the unit's syntax (§4–§11), then synthesise its 1 or 2 channels (§12–§15).
3. Any remaining bits are padding.

Units follow each other with no byte alignment between them.

### 3.6 Encoder delay and first-frame skip

* The decoder has internal latency. The first output frame of a stream holds only the windowed second half of
  nothing plus the first half of frame 0's transform, and the PQF has a 384-tap memory. [FF][CALC]
* The number of samples the PSP drops at stream start is UNKNOWN. The `fact` second word (2048 in the one observed
  file) is the main candidate (§2.4). Determine by tracing the game.
* My model shows how start-up looks. Decode one stationary spectral frame repeatedly: frame 0 rises from silence,
  frame 1 is still disturbed in its first 384 output samples, and only frames 2, 3, … are identical steady state
  (§17.3).

---

## 4. Channel-unit syntax overview

For a unit with C channels (C = 1 for MONO, 2 for STEREO), the fields come in this exact order. [FF]

1. QU count NQ = u(5) + 1. The values 29, 30 and 31 are invalid, so NQ is in 1..28 or exactly 32.
2. Mute flag, u(1).
3. Word lengths: channel 0, then channel 1 (§6).
4. Derived counts:
   * U ("used QUs") = 1 + the highest q < NQ where channel 0's word length is non-zero or (for stereo) channel 1's
     is. U = 0 if every word length is zero.
   * NSB = (subband of QU NQ−1) + 1.
   * NCSB = (subband of QU U−1) + 1, or 0 when U = 0. The QU-to-subband map is tables A.2.
5. If U > 0: scale-factor indices, channel 0 then channel 1 (§7).
6. If U > 0: the "full table" flag F = u(1), then code-table indices, channel 0 then channel 1 (§8).
7. Spectra: for each channel in turn, its spectral lines, then its power-compensation levels (§9).
8. STEREO only: a channel-swap flag set over NCSB subbands, then a sign-invert flag set over NCSB subbands (§10.1).
9. Window shape: one flag set over NSB subbands per channel, channel 0 then channel 1 (§10.2).
10. Gain-control data, channel 0 then channel 1 (§11).
11. Tone (GHA) data for the whole unit (§12).
12. Noise information: u(1). If it is 1, two more fields u(4) and u(4) follow (§13).

### 4.1 Subband flag sets [FF]

Several per-subband boolean arrays of length n use one shared coding:
1. Read A = u(1). If A = 0, every flag is 0.
2. Otherwise read B = u(1). If B = 0, every flag is 1.
3. Otherwise read n single bits, flag 0 first.

This costs **at least one bit even when n = 0**. For example, the stereo flags of a unit with U = 0 still read
one bit each.

### 4.2 "Coded count" sub-field (word lengths only) [FF]

Inside word-length decoding, channel ch sometimes reads a coded count, like this:
1. Read the tail mode M = u(2).
2. If M = 0, the coded count is N = NQ.
3. Otherwise N = u(5), which must be ≤ NQ. If M = 3, also read the split S = u(2) + 2·ch + 1.

The word-length modes in §6 say exactly when this sub-field is read. If a mode does not read it, M is 0.

---

## 5. Quantisation layout [FF]

* The 2048 spectral lines of a channel split into 32 QUs. QU q holds lines [P(q), P(q+1)), where P is tables A.1.
  QUs 0–7 have 16 lines each, 8–15 have 32, 16–21 have 64 and 22–31 have 128.
* The lines also split into 16 subbands of 128 lines (subband b holds lines 128b … 128b+127). Each QU lies inside one
  subband (A.2). Subband 0 holds QUs 0–7, subband 1 holds QUs 8–11, and so on (A.3).
* Each QU of each channel has a word length w ∈ 0..7 (0 means no coded spectrum), a scale-factor index s ∈ 0..63 and a
  code-table index t ∈ 0..7.

---

## 6. Word lengths

Before decoding channel ch, set all 32 word lengths w_ch[0..31] to 0 and the tail mode M to 0. Then read the
coding mode u(2). In the descriptions, r[q] means channel 0's already-decoded word lengths. [FF]

**Mode 0 (fixed width).** For q = 0..NQ−1, w[q] = u(3).

**Mode 1.**
* Channel 1:
  1. Read the coded count (§4.2).
  2. If N > 0, choose codebook WL(u(2)), one of WL0..WL3.
  3. For q < N, w[q] = r[q] ⊕₈ sym.
* Channel 0:
  1. Read the weight selector W = u(2).
  2. Read the coded count.
  3. If N > 0, read a position p = u(5), which must be ≤ N; a delta width d = u(2); and a minimum m = u(3).
  4. For q < p, w[q] = u(3).
  5. For p ≤ q < N, w[q] = m ⊕₈ u(d).

**Mode 2.**
1. Read the coded count first.
2. Channel 1 with N > 0:
   1. Choose codebook WL(u(2)).
   2. w[0] = r[0] ⊕₈ sym.
   3. For q = 1..N−1, w[q] = (w[q−1] + (r[q] − r[q−1]) + sym) mod 8. This predicts from the master's slope.
3. Channel 0 with N > 0:
   1. Read the pair flag P = u(1).
   2. Choose codebook WL(u(1)), so WL0 or WL1.
   3. Read the start value v = u(3) and the shape number k = u(4).
   4. Expand the shape. w[q] = v for q = 0, 1, 2. For 3 ≤ q < N, w[q] = v − Shape_WL[v][k][seg(q) − 1], using
      tables A.9 and A.8.
   5. If P = 0: for every q < N, w[q] = w[q] ⊕₈ sym.
   6. If P = 1: walk the pairs (0,1), (2,3), … up to the largest even count ≤ N. For each pair read u(1). If the bit is
      0, add a symbol to each member (first member first), modulo 8. If the bit is 1, leave the pair alone. If N is
      odd, the last QU N−1 always gets one symbol added, modulo 8, with no flag.

**Mode 3.**
1. Read the weight selector W = u(2).
2. Read the coded count.
3. If N > 0, choose codebook WL(u(2)), read w[0] = u(3), and for q = 1..N−1 set w[q] = w[q−1] ⊕₈ sym.

**Tail fill, applied after the mode.**
* If M = 2: for q = N..NQ−1, w[q] = u(1) on channel 1, or exactly 1 on channel 0 (no bits read).
* If M = 3: let E = N + S on channel 1, or E = NQ − S on channel 0, capped at 32. For q = N..E−1, w[q] = 1.

**Weights.** If W ≠ 0, then for every q < NQ add Weight_WL[3·ch + W − 1][q] (tables A.6) to w[q]. Each result must lie
in 0..7, or the frame is invalid. W is only read in mode 1 (channel 0) and mode 3. Otherwise W = 0.

When both channels are done, compute U, NSB and NCSB (§4, step 4).

---

## 7. Scale-factor indices

Skip this section entirely when U = 0. For each channel, set s[0..31] = 0 and read the mode u(2). Only QUs q < U are
coded. r[q] is channel 0's result. W is the weight selector, 0 unless the mode reads it. "Shape expansion with
(v, k)" means: s[q] = v for q < 3, and s[q] = v − Shape_SF[k][seg(q) − 1] for 3 ≤ q < U (tables A.10 and A.8). That
expansion reads v = u(6), then k = u(6). [FF]

**Mode 0.** s[q] = u(6) for q < U.

**Mode 1.**
* Channel 1: codebook SF(u(2)), one of SF0..SF3. s[q] = r[q] ⊕₆₄ sym.
* Channel 0: read W = u(2).
  * If W = 3:
    1. Do the shape expansion.
    2. Read L = u(5), d = u(2) and m = u(4) − 7.
    3. For q < L, s[q] = s[q] ⊕₆₄ (u(4) − 7).
    4. For L ≤ q < U, s[q] = s[q] ⊕₆₄ (m + u(d)).
  * Otherwise:
    1. Read L = u(5), d = u(3) and m = u(6). L must be ≤ U and d must not be 7.
    2. For q < L, s[q] = u(6).
    3. For L ≤ q < U, s[q] = (m + u(d)) mod 64.

**Mode 2.**
* Channel 1:
  1. Use codebook SF(u(2)).
  2. s[0] = r[0] ⊕₆₄ sym.
  3. For q ≥ 1, s[q] = (s[q−1] + r[q] − r[q−1] + sym) mod 64.
* Channel 0:
  1. Use codebook SF(4 + u(2)), one of SF4..SF7.
  2. Do the shape expansion.
  3. For q < U, s[q] = s[q] ⊕₆₄ sx₄(sym).

**Mode 3.**
* Channel 1: copy, s[q] = r[q].
* Channel 0: read W = u(2), then the selector e = u(2).
  * If W = 3:
    1. Use codebook SF(4 + e) and do the shape expansion.
    2. Read δ = (u(4) − 8) mod 64.
    3. s[0] = s[0] ⊕₆₄ δ.
    4. For q ≥ 1, first update δ = δ ⊕₆₄ sx₄(sym), then set s[q] = s[q] ⊕₆₄ δ.
  * Otherwise: use codebook SF(e), read s[0] = u(6), and for q ≥ 1 set s[q] = s[q−1] ⊕₆₄ sym.

**Weights.** If W is 1 or 2, then for q < U subtract Weight_SF[W − 1][q] (A.7) from s[q]. Each result must lie in
0..63.

SF0–SF3 carry raw 6-bit symbols used modulo 64. SF4–SF7 carry 4-bit symbols read as sx₄ (tables C.3). [FF]

---

## 8. Code-table indices

Skip this section when U = 0. Otherwise read the full-table flag F = u(1) once for the unit. Let mask = 7 if F = 1,
or 3 if F = 0. [FF]

For each channel:
1. Set t[0..31] = 0.
2. Read the **table set** T_ch = u(1).
3. Read the mode u(2).
4. On channel 0, mode 3 reads nothing more. All of channel 0's indices stay 0.
5. Otherwise read the count: if u(1) = 1 the count is N′ = u(5) (must be ≤ U), else N′ = U.
6. For q = 0..N′−1:
   * If this channel's w[q] ≠ 0, decode t[q] by the mode rule below.
   * Else, if this is channel 1 and channel 0's w[q] ≠ 0, read the **copy flag** t[q] = u(1). Value 0 means "copy
     channel 0's coefficients" (§9).
   * Otherwise read nothing.

Mode rules (codebooks in tables C.2):
* **Mode 0:** t[q] = u(F + 2), so 2 or 3 bits.
* **Mode 1:** t[q] = sym(CT1 if F else CT0).
* **Mode 2:** Keep a predictor π that starts at 0.
  * When q = 0 (literally index 0, not "the first coded QU"), t[0] = sym(CT1 if F else CT0).
  * When q > 0, t[q] = (π + sym(CT2 if F else CT0)) AND mask.
  * After each **decoded** value, set π = t[q]. QUs that only read a copy flag, or nothing, do not change π.
* **Mode 3** (channel 1 only): t[q] = (t₀[q] + sym(CT3 if F else CT0)) AND mask, where t₀ is channel 0's index.

Note: for channel 1, a QU with q ≥ N′ keeps t[q] = 0. If channel 0 codes that QU and channel 1 does not, the QU is
therefore *copied* (§9).

---

## 9. Spectral lines and power-compensation levels

For each channel ch in order: [FF]

1. Set all 2048 coefficients c_ch[i] = 0 (signed integers). Set the 5 power levels λ_ch[0..4] = 15, which means "off".
2. For q = 0..U−1, with w = w_ch[q] and t = t_ch[q]:
   * **If w > 0:**
     1. If F = 0, translate the index: t ← Map[T_ch][w − 1][t] (tables A.11).
     2. The spectral codebook number is n = (T_ch·8 + t)·7 + (w − 1).
     3. Read the codebook parameters (G, C, Wb, S) from tables A.12. The codewords come from SP-n or from its
        listed alias (C.6).
     4. Decode P(q+1) − P(q) lines into c_ch[P(q) …] with the line rule below.
   * **Else, if ch = 1, channel 0's w₀[q] > 0 and t = 0:** copy channel 0's coefficients of QU q into channel 1, and
     **set w₁[q] = w₀[q]**. Channel 1 keeps its own scale-factor index for this QU.
   * Otherwise the QU stays zero.
3. If U > 2, read K power levels λ_ch[0..K−1] = u(4) each, where K = NumGroups[NCSB − 1] (tables B.1). The lowest
   two QUs (about 0–344 Hz) are never compensated, which is why U ≤ 2 sends no levels. [FF]

**Line rule for parameters (G, C, Wb, S).** Let n_lines be the QU's line count. While fewer than n_lines lines are
filled: [FF]
1. If G > 1, read a group flag u(1). If the flag is 0, the next G·C lines are 0 and nothing else is read for this
   group.
2. When the flag is 1, or when G = 1 (no flag at all), decode G symbols in turn. For each symbol v from the codebook,
   produce C coefficients. Coefficient j (j = 0..C−1) is the field e = (v >> (j·Wb)) AND (2^Wb − 1).
   * If S = 1, the coefficient is sx_Wb(e).
   * If S = 0 and e ≠ 0, read a sign bit **immediately**. A sign bit of 1 makes the coefficient −e. A zero needs no
     sign bit.

The coefficients go out in increasing line order. Sign bits are interleaved directly after the symbol they belong to.
G·C always divides the QU length.

---

## 10. Stereo flags and window shapes

### 10.1 Stereo (STEREO units only) [FF]

1. Read the swap flags X[b] for b < NCSB as a subband flag set (§4.1).
2. Read the invert flags Z[b] for b < NCSB the same way.

They are applied in §14.3.

### 10.2 Window shape [FF]

For each channel, read Ω_ch[b] for b < NSB as a subband flag set. Subbands b ≥ NSB get 0. A value of 0 means the
**sine** window half; 1 means the **steep** window half (§15).

The flags of the *current* frame shape the *second* (trailing) half of this frame's IMDCT window. The flags of the
*previous* frame shape the first half.

---

## 11. Gain-control data

Each channel has, for every subband b, a point count n_b (0..7) and for each point i < n_b a level ℓ_{b,i}
(0..15) and a location x_{b,i} (0..31). Locations are in units of 4 subband samples. [FF]

For each channel:
1. Clear all 16 subbands to n = 0.
2. Read u(1). If it is 0, the channel has no gain data this frame. Go to the next channel.
3. Otherwise read the coded subband count Cg = u(4) + 1.
4. Read the replication flag u(1). If it is 1, the replicated count is Rg = u(4) + 1; otherwise Rg = Cg.
5. Decode point counts, then levels, then locations, each for b < Cg, each with its own 2-bit mode (below).
6. Validate: every x is in 0..31 and strictly increasing within a subband. Otherwise the frame is invalid.
7. For b = Cg..Rg−1, copy subband b−1's complete gain data into b, so the last coded subband repeats upward.

In the rules below, ref means channel 0's data for the same subband. "prev-sb" means this channel's data for b−1.

### 11.1 Point counts (mode u(2))

* **Mode 0:** n_b = u(3).
* **Mode 1:** n_b = sym(GC0).
* **Mode 2:**
  * Channel 1: n_b = n_ref ⊕₈ sym(GC1).
  * Channel 0: n_0 = sym(GC0), and for b ≥ 1, n_b = n_{b−1} ⊕₈ sym(GC1).
* **Mode 3:**
  * Channel 1: n_b = n_ref.
  * Channel 0: read d = u(2) and m = u(3); then n_b = m + u(d), which must be ≤ 7.

### 11.2 Levels (mode u(2))

Two helper rules:
* **Level chain** for one subband: if n > 0, ℓ_0 = sym(GC2), and ℓ_i = ℓ_{i−1} ⊕₁₆ sym(GC3) for i ≥ 1.
* **Level clone** for one subband: ℓ_i = ℓ_ref,i if i < n_ref, else 7.

The modes:
* **Mode 0:** ℓ = u(4) for every point.
* **Mode 1:**
  * Channel 1: for each point, ℓ_i = π ⊕₁₆ sym(GC5), where π = ℓ_ref,i if i < n_ref, else 7.
  * Channel 0: level chain for every subband.
* **Mode 2:**
  * Channel 1: for every subband with n > 0, read u(1). A 1 means level chain; a 0 means level clone.
  * Channel 0: subband 0 uses the level chain. For b ≥ 1, every point gets ℓ_i = π ⊕₁₆ sym(GC4), where π = prev-sb ℓ_i
    if i < prev-sb n, else 7.
* **Mode 3:**
  * Channel 1: level clone for every subband.
  * Channel 0: read d = u(2) and m = u(4); then ℓ = m + u(d), which must be ≤ 15.

### 11.3 Locations (mode u(2))

Two helper rules:
* **Direct location** for point i, with x_p the previous point's location in the same subband:
  * If i = 0 or x_p < 15, x_i = u(5).
  * Else if x_p ≥ 30, x_i = 31 and no bits are read.
  * Else x_i = x_p + 1 + u(bitlen(30 − x_p)).
* **Location chain** for one subband with n > 0: x_0 = u(5). For each i ≥ 1, x_i = x_{i−1} + sym(K), where K = GC7 if
  ℓ_i ≤ ℓ_{i−1} and GC9 if ℓ_i > ℓ_{i−1}.

The modes:
* **Mode 0:** direct location for every point of every subband.
* **Mode 1:**
  * Channel 0: location chain for every subband.
  * Channel 1, for every subband with n > 0:
    1. x_0 = π ⊕₃₂ sym(GC10), where π = x_ref,0 if n_ref > 0, else 0.
    2. For i ≥ 1, call the point "beyond" when i ≥ n_ref.
    3. If ℓ_i > ℓ_{i−1}: a beyond point gets x_i = x_{i−1} + sym(GC9). Otherwise read u(1). A 1 means a direct
       location for i; a 0 means x_i = x_ref,i.
    4. If ℓ_i ≤ ℓ_{i−1}: a beyond point gets x_i = x_{i−1} + sym(GC7). Otherwise x_i = x_ref,i ⊕₃₂ sym(GC10).
* **Mode 2:**
  * Channel 1, for every subband with n > 0: if n > n_ref, use the location chain. Otherwise read u(1): a 1 means
    location chain, a 0 means copy x_ref,i for all i < n. The flag is not read when n > n_ref.
  * Channel 0:
    1. Subband 0 gets a direct location for each point.
    2. For b ≥ 1 with n > 0: x_0 = π ⊕₃₂ sym(GC6), where π = prev-sb x_0 if prev-sb n > 0, else 0.
    3. For i ≥ 1, let "beyond" mean i ≥ prev-sb n. Pick the codebook by the table below and read δ = sym(K).
    4. A beyond point gets x_i = x_{i−1} + δ. Otherwise x_i = prev-sb x_i ⊕₃₂ δ.

    | Level step | Not beyond | Beyond |
    |---|---|---|
    | ℓ_i ≤ ℓ_{i−1} | GC6 | GC7 |
    | ℓ_i > ℓ_{i−1} | GC8 | GC9 |
* **Mode 3:**
  * Channel 1: for each point, a direct location if i ≥ n_ref, else x_i = x_ref,i.
  * Channel 0: read d = u(2) + 1 and m = u(5). Then x_{b,i} = m + i + u(d).

---

## 12. Tone (GHA) data

This section is shared by the whole unit. Tone parameters live in a list of at most 48 waves per unit (indices
0..47). For each channel and subband there is a **wave group**, which holds a pending envelope (start flag σ, start
position a, stop flag ε, stop position z), a wave count n, and a first-wave index o into the list. [FF]

1. Clear every channel's 16 wave groups: counts 0, flags 0.
2. Read the tones-present flag u(1). If it is 0, the section ends.
3. Clear the 48-entry wave list.
4. Read the amplitude mode α = u(1). The reference supports only α = 1. **α = 0 is UNKNOWN.** In that mode the
   reference expects a per-wave amplitude index that it never reads.
5. Read the tone band count B = sym(TN0) + 1.
6. STEREO only: read three subband flag sets over B bands: sharing H[b], master-swap Ms[b] and phase-invert I[b].
7. Set a running wave total to 0.
8. For each channel ch, take the bands with data (for b < B) to be all bands on channel 0, and the bands with
   H[b] = 0 on channel 1. Then, in order:

   a. **Envelope.**
   * If ch = 0, or ch = 1 and u(1) = 0, then for every band with data, in increasing b:
     * σ = u(1); a = u(5) if σ, else −1.
     * ε = u(1); z = u(5) if ε, else 32.
   * Otherwise (ch = 1 and the bit was 1), copy channel 0's four envelope values for each band with data.

   b. **Wave counts.** Read the mode with u(ch + 1), which is 1 bit on channel 0 and 2 bits on channel 1. For every
   band with data:
   * Mode 0: n = u(4).
   * Mode 1: n = sym(TN1).
   * Mode 2: n = n_ch0 ⊕₁₆ sx₃(sym(TN2)).
   * Mode 3: n = n_ch0.

   Then, for every band with data in increasing b, set o = the running total and add n to the total. The total must
   stay ≤ 48.

   c. **Frequencies** (10-bit indices f ∈ 0..1023).
   * If ch = 0, or ch = 1 and u(1) = 0, then for every band with data and n > 0:
     * The direction is u(1) when n > 1, else 0.
     * **Direction 1 (descending):** f_{n−1} = u(10); then for i = n−2 down to 0, f_i = u(bitlen(f_{i+1})).
     * **Direction 0 (ascending):** for i = 0..n−1:
       * If i = 0 or f_{i−1} < 512, f_i = u(10).
       * Otherwise let k = bitlen(1023 − f_{i−1}); then f_i = u(k) + 1024 − 2^k.
   * Otherwise (channel 1, bit 1), for every band with data and n > 0, and each i < n:
     * f_i = (π + sx₈(sym(TN6))) mod 1024.
     * π is channel 0's f_i in the same band if i < n_ch0. Otherwise it is channel 0's last f in the band, or 0 if
       channel 0 has no waves there.

   d. **Amplitude reference map** (channel 1 only). For each band with data and each wave j:
   * Find the channel-0 wave i in the same band with the smallest |f_j − f_i|. Ties keep the lowest i. Start from a
     "best distance" of 1024 and accept only strictly smaller distances.
   * If that distance is < 8, the reference is that wave.
   * Otherwise, if j < n_ch0, the reference is channel 0's wave j.
   * Otherwise there is no reference.

   e. **Amplitudes** (6-bit amplitude scale index A). Read the mode u(ch + 1). Then:
   * Mode 0: A = u(6) per wave. With α = 0, only the first wave of the band is read.
   * Mode 1: A = sym(TN3) + 20 per wave. With α = 0, only the first wave: sym(TN4) + 24.
   * Mode 2: A = (π + sx₅(sym(TN5))) mod 64 per wave, where π is the reference wave's A, or 34 if there is none.
   * Mode 3: A = the reference wave's A, or 32 if there is none.

   f. **Phases:** for each band with data, each wave gets a phase index φ = u(5).
9. STEREO, after both channels, for each b < B:
   * If H[b] = 1, channel 1's wave group for b becomes a copy of channel 0's: same envelope, same count, same
     first-wave index. The two channels share the wave parameters.
   * Then, if Ms[b] = 1, exchange the two channels' wave groups for b.
   * I[b] is applied at synthesis, on channel 1 only (§15.2).

---

## 13. Noise information

If the flag u(1) is 1, a 4-bit level index and a 4-bit table index follow. The reference parses both and **never
uses them** in synthesis. [FF] Their effect on the PSP is UNKNOWN. Implementing them as no-ops matches the
reference.

---

## 14. Spectrum reconstruction

### 14.1 Dequantisation [FF]

* If the unit is muted, every channel's reconstructed spectrum is all zero. Skip §14.2 and §14.3, but still run
  §15. Gain, window and tone state still advance.
* Otherwise, for each channel and each QU q < U with w = w_ch[q] > 0 (including the w copied in §9), every line i of
  the QU gets

  Y_ch[i] = c_ch[i] · SF(s_ch[q]) · MS(w)

  The SF table is tables A.4 and MS is A.5. Every other line is 0.

### 14.2 Power compensation (noise substitution) [FF]

Run this for each channel ch and each subband b < NCSB, after dequantisation and before §14.3.

1. **Noise start index**, computed once per unit:
   * R = Σ_{q<U} (s₀[q] + s₁[q]). A MONO unit adds only s₀; its s₁ is all zero.
   * The subband's start index is ρ_b = (R + 128·b) AND 0x3FC.
2. **Source channel:** e = ch, except in a STEREO unit with X[b] = 1, where e = 1 − ch. Power level and gain data
   come from channel e. Word length and scale factor come from channel ch.
3. Let g = λ_e[group(b)], with group from tables B.2. If g = 15, skip this subband.
4. Noise vector: z[j] = NZ[(ρ_b + j) mod 1024] for j = 0..127 (tables B.4).
5. **Gain correction.** Take G1 = channel e's gain data of subband b for the current frame and G0 = for the previous
   frame.
   * γ = 6 − ℓ_{G1,0} if G1 has points, else 0.
   * v = max(0, max over points i of G0 of (γ − (ℓ_{G0,i} − 6)), max over points i of G1 of (6 − ℓ_{G1,i})).
   * The group level is Λ = PL(g) / 2^v (tables B.3).
6. For every QU q of subband b, skipping QUs 0 and 1 when b = 0, with w = w_ch[q] > 0:

   κ = SF(s_ch[q]) · MS(w) / 2^w · Λ

   Then Y_ch[P(q) + j] += κ · z[j] for j = 0..len(q)−1. **The noise index restarts at z[0] for every QU.**

### 14.3 Stereo processing (STEREO only) [FF]

For each b < NCSB, after both channels have finished §14.2:
1. If X[b] = 1, exchange lines 128b…128b+127 between the two channels.
2. Then, if Z[b] = 1, negate those lines of channel 1.

---

## 15. Synthesis

### 15.1 Per-subband IMDCT, window, gain compensation and overlap

For each channel and each subband b < NSB:

**(a) Inverse transform.** [FF][CALC]
1. Take the 128 lines X[k] = Y[128b + k].
2. If b is **odd**, reverse them first: X[k] ← X[127 − k].
3. Compute 256 samples:

   y[n] = Σ_{k=0}^{127} X[k] · cos( (π/128) · (n + 1/2 + 64) · (k + 1/2) ),   n = 0..255

   The scale is 1. I derived the sign and scale from the reference transform convention: its "scale −1" inverse
   MDCT equals the textbook formula above exactly.

**(b) Window**, using p = Ω_prev[b] (previous frame) and c = Ω_cur[b] (this frame). [FF] Define
s128(n) = sin((n + 1/2)·π/256) for n = 0..127 and s64(n) = sin((n + 1/2)·π/128) for n = 0..63.
* First half:
  * If p = 0 (sine), y[n] ×= s128(n) for n = 0..127.
  * If p = 1 (steep), y[0..31] = 0, then y[32 + i] ×= s64(i) for i = 0..63. Samples 96..127 are unchanged.
* Second half:
  * If c = 0, y[128 + i] ×= s128(127 − i) for i = 0..127.
  * If c = 1, samples 128..159 are unchanged, y[160 + i] ×= s64(63 − i) for i = 0..63, and y[224..255] = 0.

**(c) Gain compensation and overlap-add** (128 output samples t[0..127]). The overlap buffer O (128 values per
subband, initially 0) holds the previous frame's y[128..255]. [FF]

Take Gp = this channel and subband's gain data from the **previous** frame and Gc = from the **current** frame.
Define lev(ℓ) = 2^(6 − ℓ), so ℓ = 6 is unity, 0 is ×64 and 15 is ×2⁻⁹.
1. Scale for the new half: μ = lev(ℓ_{Gc,0}) if Gc has points, else 1.
2. Base: t[n] = y[n]·μ + O[n] for n = 0..127.
3. If Gp has points (count np), walk them in order with a position π that starts at 0. For point i:
   * Let E = 4·x_i.
   * Let L = lev(ℓ_i), and let the step be r = 2^(−(ℓ_next − ℓ_i)/4), where ℓ_next = ℓ_{i+1} if i+1 < np, else 6.
   * While π < E: t[π] ×= L, then π += 1.
   * For the next 4 samples (π = E … E+3): t[π] ×= L, then L ×= r, then π += 1.

   Samples after the last point's ramp keep gain 1.
4. Update O = y[128..255].

For subbands b ≥ NSB, the output t is 0 and the overlap buffer O is set to 0.

### 15.2 Tone synthesis

Tone synthesis runs if this frame or the previous frame had tones present. For each channel and each b < NSB where
the previous-frame group ("old") or the current-frame group ("new") has n > 0: [FF]

**(a) Combined envelope of "new"**, in 4-sample units on a 64-unit timeline. Units 0–31 are the previous frame's
second half; units 32–63 are the current frame's own region. Each frame's pending envelope is the (σ, a, ε, z) of §12.
* Start:
  * If new.σ and new.a < new.z, start is present at new.a + 32.
  * Else if old.σ, start is present at old.a.
  * Else there is no start, at position 0.
* Stop:
  * If old.ε and old.z ≥ (the start position just computed), stop is present at old.z.
  * Else if new.ε, stop is present at new.z + 32.
  * Else there is no stop, at position 64.

Store this combined envelope with "new". It is used as "old's combined envelope" in the next frame. If it was never
computed (the group had no synthesis call), treat it as no start at 0 and no stop at 0.

**(b) Regions.** R1 (old waves, played over this frame) is visible when old's combined stop ≥ 32. R2 (new waves) is
visible when new's combined start < 32.

**(c) Render one region** with offset o (128 for old, 0 for new), into a zeroed 128-sample buffer. For each wave of
the group:
* A wave has frequency index f, amplitude index A and phase index φ, taken from the matching frame's wave list.
* amp = 2^((A − 3)/4).
* Start index: m = (64·φ − (o XOR 128)·f) mod 2048.
* For i = 0..127, add amp · sin(2π·m/2048) to the buffer, then m ← (m + f) mod 2048.

In closed form, a wave with phase φ is anchored at its own frame's subband-sample 128 (the frame boundary):
value(τ) = amp·sin(2π(64φ + f·(τ − 128))/2048). Here τ counts subband samples from the start of that frame's region,
so old waves continue phase-continuously into the next frame.

Then:
* If the group's I flag (phase invert, of the matching frame) is 1 **and this is channel 1**, negate the buffer.
* **Fade-in:** if the combined envelope has a start, let P = 4·start − o.
  * If 0 < P ≤ 128, zero samples 0..P−1.
  * Unless the envelope also has a stop with stop = start, multiply samples P..P+3 by Hn(0), Hn(32), Hn(64), Hn(96).
    Ignore indices ≥ 128.
* **Fade-out:** if it has a stop, let P = 4·(stop + 1) − o.
  * If 0 < P ≤ 128, multiply samples P−4..P−1 by Hn(96), Hn(64), Hn(32), Hn(0). Ignore indices < 0.
  * Zero samples P..127.

Here Hn(i) = (1 − cos(2πi/256))/2, so Hn(0) = 0, Hn(32) = 0.1464466, Hn(64) = 0.5 and Hn(96) = 0.8535534.

**(d) Cross-fade.** Render W1 from "old" with o = 128 only if old.n > 0 and R1 is visible; otherwise W1 = 0. Render
W2 from "new" with o = 0 only if new.n > 0 and R2 is visible; otherwise W2 = 0.
* If both are rendered: W1[i] ×= Hn(128 + i) and W2[i] ×= Hn(i).
* Otherwise: W1 ×= Hn(128 + i) if old.n > 0 and old's combined envelope has no stop; W2 ×= Hn(i) if new.n > 0 and
  new's combined envelope has no start.

Finally add W1 + W2 to the subband's 128 time samples t (from §15.1).

### 15.3 16-band PQF synthesis

This produces 2048 output samples per channel from the 16 × 128 subband samples t_b[s]. Each channel has its own
history: two arrays Ha and Hb of 24 × 8 values and a pointer p. All of it starts at zero, with p = 0. [FF][CALC]

For s = 0..127:
1. Gather x[b] = t_b[s] for b = 0..15.
2. Compute 16 values:

   v[m] = −(1/1024) · Σ_{b=0}^{15} x[b] · cos( (π/16)(m + 16.5)(b + 0.5) ),   m = 0..15

   Equivalently, v[m] = (1/1024) Σ_b (−1)^b x[b] sin((π/16)(m + 1/2)(b + 1/2)). My model checked the identity to
   1e-17. The 1/1024 equals the reference's 32/32768, which folds in the output normalisation.
3. Store Ha[p][i] = v[8 + i] and Hb[p][i] = v[7 − i] for i = 0..7.
4. For i = 0..7, the output samples are:

   out[16s + i] = Σ_{τ=0}^{11} ( Ha[(p+2τ) mod 24][i] · H1[τ][i] + Hb[(p+2τ+1) mod 24][i] · H2[τ][i] )

   out[16s + 8 + i] = Σ_{τ=0}^{11} ( Ha[(p+2τ) mod 24][7−i] · H1[τ][8+i] + Hb[(p+2τ+1) mod 24][7−i] · H2[τ][8+i] )

   H1 and H2 are the 384 prototype taps in tables B.5. H2 is a signed mirror of H1, as stated there.
5. Set p = (p − 1) mod 24.

Reading the ring by age: Ha at (p + a) holds the vector from a steps ago. Each output therefore mixes even-age
vectors through H1 and odd-age vectors through H2, over the last 24 steps.

Note: the reference's lookup table is commented as "mod 23", but its effective ring length is **24**. All
arithmetic above is mod 24, and the arrays have 24 rows. [FF][CALC]

### 15.4 End-of-frame state rotation [FF]

After both channels of a unit are synthesised, the current frame's window flags, gain data, wave groups (with their
combined envelopes) and wave list become "previous". The next frame decodes into fresh "current" storage. The
overlap buffers and PQF histories persist.

---

## 16. Output

* **Range.** The PQF output is a float near [−1, 1]: full scale is ±1.0. Convert to s16 with
  q = clamp(round(32768·x), −32768, 32767). This matches the usual float-to-s16 conversion applied downstream of the
  reference. [FF][CALC]
* **Interleaving.** The decoder produces planar channels. For stereo, interleave L, R. Channel order is §3.4.
* **Mono to the PSP.** Whether sceAtrac hands mono out as mono or duplicated to stereo is API behaviour. It is UNKNOWN
  from permitted sources. Determine by tracing the game: check the output buffer size the game requests per
  sceAtracDecodeData call.

---

## 17. Persistent state, reset, seeking and looping

### 17.1 State per channel unit

* The overlap buffer: 2 channels × 2048 floats.
* PQF history: 2 channels × (2 × 24 × 8) floats plus a pointer.
* Previous-frame window flags, gain data and wave groups with combined envelopes.
* The previous-frame wave list.

Reset means all of it goes to zero, with flags 0, point counts 0 and wave counts 0.

### 17.2 Seeking and looping

* The decoder is stateful. Starting at frame k gives a transient unless the state is primed.
* A practical rule [CALC]: to start output at frame k, reset, then decode from frame k−1, or better k−2, and discard
  that output. One frame of priming fills the overlap. A second frame also settles the PQF history (384 taps, under
  one frame) and the previous-frame gain and tone data.
* How sceAtrac implements looping, and which priming it uses, is UNKNOWN. Determine by tracing Ridge Racer's
  loop-forever BGM; compare the samples around the loop point against a straight decode.

### 17.3 Start-up example [CALC]

This example was corrected on 2026-10-13. The earlier text claimed frames 1 and 2 were identical; it had compared
only peak values.

Decode the §18.2 frame four times in a row from reset:
* frame 0, samples 0–7: all 0 (s16). Every one of its 2048 samples differs from frame 1.
* frame 1, samples 0–7: 193 193 194 194 194 194 194 194.
* frame 2, samples 0–7: 222 222 222 222 222 221 221 221.
* Frames 1 and 2 differ only in samples 0..367: 231 s16 samples differ, with a largest float difference of 8.67e−4.
  From sample 368 on they agree. For example, samples 376–391 are 155 155 155 155 154 154 154 153 153 153 153 153 152
  152 152 151 in both.
* frame 3 is identical to frame 2 in every sample.

Why: the overlap buffer (§15.1) carries only one frame, so frame 1's *subband* samples are already steady. The PQF
history (§15.3) is different. Its 24-entry ring keeps the last 23 earlier subband vectors, and at the start of frame 1
those vectors are frame 0's transient ones. So frame 1's first 24 PQF steps, output samples 0..383, still carry frame 0.
The last taps of the prototype are tiny (around 1e−7), so no visible difference remains past sample 367. Output is
fully steady from frame 2. This is why §17.2 recommends two frames of priming.

---

## 18. Worked examples

All numbers come from my own Python model of this document. [CALC]

### 18.1 Container

The D9 stereo header's codec bytes are `01 00 28 5C 00 00 00 00 00 00 00 00`. That is version 1 and config 0x285C:
44100 Hz, id 2 (stereo), 744 bytes, 128.17 kbit/s. Ridge Racer's expected config is 0x242E: 44100 Hz, id 1 (mono),
376 bytes, 64.77 kbit/s.

### 18.2 A complete mono frame, bit by bit

The frame is NQ = 8, QU 0 with word length 3 and scale index 40, two non-zero coefficients, and nothing else. Its
84 bits, grouped by field:

| Bits | Field |
|---|---|
| `0` | start bit |
| `00` | MONO unit |
| `00111` | NQ − 1 = 7 |
| `0` | not muted |
| `00` | WL mode 0 |
| `011 000 000 000 000 000 000 000` | w[0..7] = 3,0,0,0,0,0,0,0, so U = 1, NSB = 1, NCSB = 1 |
| `00` `101000` | SF mode 0, s[0] = 40 |
| `1` | F = 1 (full tables) |
| `0` `00` `0` `000` | table set 0, CT mode 0, no explicit count, t[0] = 0 |

The spectrum uses codebook n = (0·8 + 0)·7 + 2 = 2, so SP2 with G = 1, C = 2, Wb = 3, S = 1:

| Bits | Field |
|---|---|
| `101110` | symbol 58 = 0b111010: coefficient 0 = 010₂ = 2, coefficient 1 = sx₃(111₂) = −1 |
| `000` ×7 | symbol 0 seven times: the remaining 14 lines are 0 |
| (none) | U ≤ 2, so no power levels |
| `0` | window flag set: all sine |
| `0` | no gain data |
| `0` | no tones |
| `0` | no noise |
| `11` | terminator |

The first bytes of the frame are `07 0c 00 00 05 10 17 00 00 00 30`, followed by zero padding to 376 bytes.
Dequantisation gives Y[0] = 2·SF(40)·MS(3) = 2 × 287.46875 × 0.32058716 = 184.3176 and Y[1] = −92.1588.

### 18.3 Codebook decode

The bits `1101 0 11111` through WL2 give the symbols 5, 0, 4 and consume 10 bits.

### 18.4 IMDCT and window

Input X[0] = 1, every other line 0, even subband.
* Sine/sine windows: y[0] = 0.0043120, y[1] = 0.0127737, y[63] = 0.0043120, y[64] = −0.0043653,
  y[127] = −0.7027415, y[128] = −0.7114188, y[191] = −0.7114188, y[255] = −0.0043653.
* Steep/steep windows: y[0] = y[31] = 0, y[32] = 0.0046265, y[95] = −0.3769790, y[127] = −0.7027547,
  y[159] = −0.9214, y[160] = −0.9261405, y[223] = −0.0113660, y[224] = 0.

### 18.5 Gain compensation

Previous-frame gain data has one point, ℓ = 4 and x = 8. The current frame has none. With y ≡ 1 and O = 0:
* t[0..31] = 4.0
* t[32..35] = 4.0, 2.828427, 2.0, 1.414214
* t[36..] = 1.0

If instead the current frame has one point with ℓ = 8, then μ = 2^(6−8) = 0.25.

### 18.6 Power compensation

Take PL(4) = 1.59375, SF(30) = 28.520508 and MS(2) = 0.44882202. With v = 0 that gives κ = 28.520508 × 0.44882202 / 4 ×
1.59375 = 5.10025.

If R = 1000, the start indices for subbands 0..3 are 1000, 104, 232, 360. The noise values NZ(1000..1003) are 0.0,
−0.24237061, 0.30899048, 0.29504395.

### 18.7 Tone synthesis and the PQF frequency map

The test is one wave, f = 100, A = 40, φ = 0, decoded over 4 frames. The output peak is 0.01852, about 607 in s16, close
to amp = 2^(37/4) = 609. So in s16 terms a tone's amplitude is about amp.

The measured output frequency confirms the band mapping:

| Band | f | Measured | Predicted |
|---:|---:|---:|---:|
| 0 | 100 | 129 Hz | 134.6 |
| 1 | 100 | 2627.5 Hz | 2621.7 |
| 2 | 300 | 3165.75 Hz | 3160.0 |
| 5 | 700 | 7321 Hz | 7326.7 |

The prediction for even bands is F = b·1378.125 + f·1.3458 Hz. For odd bands the spectrum is mirrored:
F = (b+1)·1378.125 − f·1.3458 Hz. The measurements agree within the 10.8 Hz resolution of the 4096-sample check. Use
this mapping to check your PQF channel order.

### 18.8 PQF impulse

Subband 0 sample 0 = 1024, everything else 0, history zero. The output is non-zero for exactly samples 0..383 (384
taps):
* out[0] = −4.322428e−7, out[1] = −6.474192e−7, out[7] = 1.050412e−5, out[8] = −1.182436e−5
* out[184] = −1.497492e−3, out[191] = −2.311928e−2, out[192] = −2.550819e−2, out[200] = −2.942218e−2
* out[383] = −3.917620e−7
* The sum of all outputs is −0.4999998.

### 18.9 STEREO unit with nothing coded

These 71 bits decode to silence:
`0 01 00111 0 00 000×8 00 000×8 0 0 0 0 0 0 0 0 11`. In order: start bit, STEREO, NQ = 8, not muted, two WL mode-0
blocks, then the one-bit swap set, the one-bit invert set, two window sets, two gain-absent bits, tones-absent,
noise-absent and the terminator. U = 0 skips scale factors and code tables, but the two stereo flag sets still cost a
bit each (§4.1).

---

## 19. Errors the reference rejects

The reference treats each of these as an invalid frame. [FF]
* The start bit is 1.
* The unit type does not match the configuration, or is EXTENSION.
* NQ is 29..31.
* A coded count is > NQ, a word-length position is > N, or the code-table count is > U.
* A weighted word length falls outside 0..7, or a weighted scale index falls outside 0..63.
* Scale-factor mode 1 has L > U or d = 7.
* A gain count is > 7, a gain level is > 15, or a gain location is invalid.
* There are more than 48 tones.
* Amplitude mode is 0.

A sensible emulator policy is to output silence for that frame and keep the state. What the PSP does is UNKNOWN.

---

## 20. Modes in scope and deferred

* **In scope:** MONO and STEREO units (configuration ids 1 and 2) at 44.1 kHz, every frame size from §3.2, amplitude
  mode 1, and every word-length, scale-factor, code-table, gain and tone coding mode above.
* **Deferred / UNKNOWN:**
  * The EXTENSION unit (type 2).
  * Tone amplitude mode 0.
  * The use of the noise fields.
  * Multichannel ids 3–7. The syntax is the same per unit, so this is low risk.
  * ATRAC3plus Advanced Lossless: FFmpeg decodes only its lossy core, through the same decoder, and the lossless
    layer is unknown.
  * Rates other than 44.1 kHz.
  * The PSP's error-concealment behaviour.

---

## 21. Consolidated UNKNOWN list (this file)

1. The meaning of the 8 reserved bytes after the config word in the `fmt ` extension.
2. The meaning of the second and third `fact` words. 2048 is observed for 44.1 kHz; it is probably the start skip.
3. The `smpl` loop-point reference frame (relative to the skip or not) and whether the end is inclusive, on the PSP.
4. The channel mask written for mono files.
5. The exact number of samples the PSP drops at stream start (encoder delay).
6. The sceAtrac output format for mono (mono or duplicated stereo).
7. How sceAtrac primes the decoder when seeking and looping.
8. The EXTENSION unit's syntax.
9. Tone amplitude mode 0 (per-wave amplitude index syntax and scale; the reference implies amp × (index+1)/15.13).
10. The effect of the noise level and table indices.
11. PSP behaviour on invalid frames.
