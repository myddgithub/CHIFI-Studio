#!/usr/bin/env python3
"""Slice a vocal stem by lyric lines, run SOFA, and restore whole-track times.

Chinese lines use the Mandarin model and toneless pinyin. English lines use the
English model and dictionary words. This wrapper keeps the original characters
or words, then writes align.json plus a merged TextGrid on the vocal stem's own
timeline, which starts at 0.
"""

from __future__ import annotations

import argparse
import json
import re
import shutil
import subprocess
import sys
import wave
from pathlib import Path

PAD_SECS = 0.40
SILENCE = {"", "sp", "ap", "sil", "pau", "<eps>", "eps", "br", "cl"}
LRC_TIME = re.compile(r"\[(\d{1,3}):(\d{2})(?:[.:](\d{1,3}))?\]")
CJK = re.compile(r"[\u3400-\u9fff]")
LATIN = re.compile(r"[A-Za-z]")
EN_WORD = re.compile(r"[A-Za-z]+(?:'[A-Za-z]+)?")
INVISIBLE = dict.fromkeys(map(ord, "\ufeff\u200b\u200c\u200d\u2060\u00a0"), None)
CREDIT = re.compile(r"^(作词|作曲|词|曲|编曲|演唱|歌手|专辑|制作人|制作|监制|出品)[:：]")
# Longest roles first, so 制作人 is not read as 制作. Matches src/align.rs.
ZH_CREDIT_ROLES = (
    "制作统筹",
    "制作人",
    "录音室",
    "电贝斯",
    "发行人",
    "出品人",
    "作词",
    "作曲",
    "编曲",
    "演唱",
    "歌手",
    "专辑",
    "监制",
    "出品",
    "录音",
    "混音",
    "母带",
    "合声",
    "和声",
    "和音",
    "伴唱",
    "配器",
    "统筹",
    "混缩",
    "后期",
    "企划",
    "唢呐",
    "贝斯",
    "吉他",
    "钢琴",
    "弦乐",
    "鼓手",
    "发行",
    "演奏",
    "制作",
    "词",
    "曲",
)
EN_CREDIT_HEADS = {
    "lyric",
    "lyrics",
    "music",
    "composed",
    "composer",
    "written",
    "arranged",
    "arrangement",
    "produced",
    "producer",
    "singer",
    "artist",
    "album",
    "vocal",
    "vocals",
}
SPOKEN = re.compile(r"^白[:：]\s*")
TITLE_LINE = re.compile(r"^.+\s+[-–—]\s+.+$")
MIN_SLICE_SECS = 0.60


def log(message: str) -> None:
    print(message, flush=True)


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description="Align vocal lyrics with SOFA")
    parser.add_argument("--vocals", required=True)
    parser.add_argument("--lyrics", required=True)
    parser.add_argument("--sofa-dir", required=True)
    parser.add_argument("--model", required=True)
    parser.add_argument("--dictionary", required=True)
    parser.add_argument("--english-model", default="")
    parser.add_argument("--english-dictionary", default="")
    parser.add_argument("--out-align", required=True)
    parser.add_argument("--out-textgrid", required=True)
    parser.add_argument("--work-dir", required=True)
    parser.add_argument("--time-shift", type=float, default=0.0)
    parser.add_argument("--prepare-only", action="store_true")
    parser.add_argument("--keep-work", action="store_true")
    return parser.parse_args()


def read_text(path: Path) -> str:
    data = path.read_bytes()
    if data.startswith(b"\xff\xfe"):
        return data.decode("utf-16-le")
    if data.startswith(b"\xfe\xff"):
        return data.decode("utf-16-be")
    return data.decode("utf-8-sig")


def wav_duration(path: Path) -> float:
    with wave.open(str(path), "rb") as wav:
        return wav.getnframes() / float(wav.getframerate())


def slice_wav(src: Path, dest: Path, start: float, end: float) -> None:
    with wave.open(str(src), "rb") as wav:
        rate = wav.getframerate()
        channels = wav.getnchannels()
        width = wav.getsampwidth()
        frames = wav.getnframes()
        start_frame = max(0, min(frames, int(round(start * rate))))
        end_frame = max(start_frame + 1, min(frames, int(round(end * rate))))
        wav.setpos(start_frame)
        payload = wav.readframes(end_frame - start_frame)
    with wave.open(str(dest), "wb") as out:
        out.setnchannels(channels)
        out.setsampwidth(width)
        out.setframerate(rate)
        out.writeframes(payload)


def clean_lyric_body(text: str) -> str:
    """Drop BOM and other invisible marks, then any leftover [id:]/[ti:] tags."""
    text = text.translate(INVISIBLE).strip()
    while text.startswith("["):
        end = text.find("]")
        if end < 0:
            break
        text = text[end + 1 :].translate(INVISIBLE).strip()
    return text


def role_rest_is_credit(rest: str) -> bool:
    rest = rest.lstrip(" \t")
    if not rest:
        return True
    return rest[0] in ":：" or rest[0].isascii() and rest[0].isalpha()


def is_zh_credit_line(text: str) -> bool:
    """Chinese or bilingual credits, including 词Lyrics by：刀郎. Matches src/align.rs."""
    text = text.strip()
    if not text:
        return False
    upper = text.upper()
    for tag in ("OP", "SP", "ISRC"):
        if upper.startswith(tag):
            rest = text[len(tag) :]
            token = (not rest) or (not rest[0].isascii()) or (not rest[0].isalpha())
            if token and (len(text) <= 16 or ":" in text or "：" in text):
                return True
    return any(
        text.startswith(role) and role_rest_is_credit(text[len(role) :])
        for role in ZH_CREDIT_ROLES
    )


def is_credit_line(text: str) -> bool:
    """Credit lines such as "Written by ..." or "Lyrics: ...". Matches src/align.rs."""
    if is_zh_credit_line(text):
        return True
    lower = text.strip().lower()
    head = re.match(r"[a-z]+", lower)
    if head is None or head.group(0) not in EN_CREDIT_HEADS:
        return False
    rest = lower[head.end() :].lstrip(" \t")
    if rest.startswith((":", "：")):
        return True
    while True:
        rest = rest.lstrip(" \t")
        if re.match(r"by\b", rest):
            return True
        # "Music and Lyrics by ..." keeps adding words before the "by".
        tail = re.match(r"and\s+[a-z]+", rest)
        if tail is None:
            return False
        rest = rest[tail.end() :]


def lyric_text_for_align(text: str) -> str | None:
    """Keep sung or spoken words. Drop LRC headers, credits, and title cards."""
    text = clean_lyric_body(text)
    if not text or (text.startswith("[") and text.endswith("]")):
        return None
    if CREDIT.match(text) or is_credit_line(text) or TITLE_LINE.match(text):
        return None
    text = SPOKEN.sub("", text).strip()
    if not text or not (CJK.search(text) or LATIN.search(text)):
        return None
    return text


def leading_stamp_count(raw: str) -> int:
    pos = 0
    count = 0
    while True:
        match = LRC_TIME.match(raw, pos)
        if not match:
            break
        count += 1
        pos = match.end()
    return count


def parse_lyrics(text: str, duration: float, shift: float) -> list[dict]:
    lines = []
    synced = False
    for raw in text.splitlines():
        raw = raw.translate(INVISIBLE)
        stamps = list(LRC_TIME.finditer(raw))
        body = lyric_text_for_align(LRC_TIME.sub("", raw))
        if not body:
            continue
        if stamps:
            synced = True
            # Leading tags repeat the same line. Timestamps between words are
            # enhanced LRC and still describe one line, starting at the first tag.
            use = stamps if leading_stamp_count(raw) == len(stamps) else stamps[:1]
            for stamp in use:
                minutes = int(stamp.group(1))
                seconds = int(stamp.group(2))
                frac = stamp.group(3) or "0"
                scale = 10 ** len(frac)
                time = minutes * 60 + seconds + int(frac) / scale + shift
                lines.append({"time": max(0.0, time), "text": body})
        else:
            lines.append({"time": None, "text": body})
    if not lines:
        raise SystemExit("lyrics file has no singable lines")
    if not synced:
        raise SystemExit("lyrics need line timestamps; load or save a synced LRC first")

    lines.sort(key=lambda item: item["time"])
    segments = []
    for index, item in enumerate(lines):
        start = item["time"]
        if index + 1 < len(lines):
            end = lines[index + 1]["time"]
        else:
            end = min(duration, start + 8.0)
        # A long gap before the next line is an interlude, not part of this line.
        if end - start > 8.0:
            end = min(duration, start + 8.0)
        if end <= start:
            end = min(duration, start + 0.4)
        segments.append(
            {
                "start": start,
                "end": end,
                "text": item["text"],
                "line_idx": index,
            }
        )
    return segments


def padded_bounds(segments: list[dict], duration: float) -> list[tuple[float, float]]:
    bounds = []
    for index, segment in enumerate(segments):
        start = max(0.0, segment["start"] - PAD_SECS)
        end = min(duration, segment["end"] + PAD_SECS)
        if index > 0:
            prev_end = segments[index - 1]["end"]
            start = max(start, (prev_end + segment["start"]) * 0.5)
        if index + 1 < len(segments):
            next_start = segments[index + 1]["start"]
            end = min(end, (segment["end"] + next_start) * 0.5)
        if end - start < MIN_SLICE_SECS:
            end = min(duration, start + MIN_SLICE_SECS)
        if end <= start:
            end = min(duration, start + 0.2)
        bounds.append((start, end))
    return bounds


def load_dictionary(path: Path) -> set[str]:
    words = set()
    for raw in read_text(path).splitlines():
        parts = raw.split()
        if parts:
            words.add(parts[0].lower())
    return words


def normalize_pinyin(token: str) -> str:
    token = token.lower().replace("u:", "v").replace("ü", "v")
    # opencpop-extension keeps ju/qu/xu/yu, and writes lü/nü as lv/nv.
    return (
        token.replace("lü", "lv")
        .replace("nü", "nv")
        .replace("lve", "lve")
        .replace("nve", "nve")
    )


def line_language(text: str) -> str:
    if CJK.search(text):
        return "zh"
    return "en"


def english_tokens(text: str, dictionary: set[str]) -> list[dict]:
    tokens = []
    normalized = text.replace("’", "'").replace("‘", "'")
    for match in EN_WORD.finditer(normalized):
        shown = match.group(0)
        lab = shown.lower()
        if lab not in dictionary and lab.replace("'", "") in dictionary:
            lab = lab.replace("'", "")
        if lab not in dictionary:
            log(f"dictionary miss: {shown}")
            continue
        tokens.append({"text": shown, "pinyin": "", "tone": None, "lab": lab})
    return tokens


def line_tokens(text: str, dictionary: set[str]) -> list[dict]:
    try:
        from pypinyin import Style, lazy_pinyin
    except ImportError as exc:
        raise SystemExit("pypinyin is required: pip install pypinyin") from exc

    chars = [ch for ch in text if CJK.match(ch) or ch.isascii() and ch.isalnum()]
    if not chars:
        return []
    plain = lazy_pinyin(chars, style=Style.NORMAL, errors=lambda item: list(item))
    tones = lazy_pinyin(chars, style=Style.TONE3, neutral_tone_with_five=True, errors=lambda item: list(item))
    tokens = []
    for char, py, tone_py in zip(chars, plain, tones):
        if not CJK.match(char):
            lab = re.sub(r"[^A-Za-z]", "", char).lower()
            if not lab:
                continue
            tokens.append({"text": char, "pinyin": lab, "tone": None, "lab": lab})
            continue
        lab = normalize_pinyin(py if isinstance(py, str) else "".join(py))
        tone_text = tone_py if isinstance(tone_py, str) else "".join(tone_py)
        tone = None
        match = re.search(r"([1-5])$", tone_text)
        if match:
            tone = int(match.group(1))
        if lab not in dictionary:
            log(f"dictionary miss: {char} -> {lab}")
            continue
        tokens.append({"text": char, "pinyin": lab, "tone": tone, "lab": lab})
    return tokens


def parse_textgrid(path: Path) -> dict[str, list[dict]]:
    text = read_text(path)
    if "name = " in text:
        return parse_long_textgrid(text)
    return parse_short_textgrid(text)


def parse_long_textgrid(text: str) -> dict[str, list[dict]]:
    tiers: dict[str, list[dict]] = {}
    current = None
    start = end = None
    for raw in text.splitlines():
        line = raw.strip()
        if line.startswith("name = "):
            current = line.split("=", 1)[1].strip().strip('"')
            tiers.setdefault(current, [])
            start = end = None
        elif line.startswith("xmin = ") and current is not None:
            start = float(line.split("=", 1)[1])
        elif line.startswith("xmax = ") and current is not None:
            end = float(line.split("=", 1)[1])
        elif line.startswith("text = ") and current is not None and start is not None and end is not None:
            label = line.split("=", 1)[1].strip().strip('"').replace('""', '"')
            tiers[current].append({"start": start, "end": end, "text": label})
            start = end = None
    return tiers


def parse_short_textgrid(text: str) -> dict[str, list[dict]]:
    lines = [line.strip() for line in text.splitlines() if line.strip()]
    tiers: dict[str, list[dict]] = {}
    index = 0
    while index < len(lines):
        if lines[index].strip('"') != "IntervalTier" or index + 1 >= len(lines):
            index += 1
            continue
        name = lines[index + 1].strip('"')
        index += 4
        if index >= len(lines):
            break
        count = int(float(lines[index]))
        index += 1
        intervals = []
        for _ in range(count):
            if index + 2 >= len(lines):
                break
            start = float(lines[index])
            end = float(lines[index + 1])
            label = lines[index + 2].strip('"').replace('""', '"')
            intervals.append({"start": start, "end": end, "text": label})
            index += 3
        tiers[name] = intervals
    return tiers


def is_silence(label: str) -> bool:
    return label.strip().lower() in SILENCE


def phones_inside(phones: list[dict], start: float, end: float, offset: float) -> list[dict]:
    found = []
    for phone in phones:
        mid = (phone["start"] + phone["end"]) * 0.5
        if start <= mid < end and not is_silence(phone["text"]):
            found.append(
                {
                    "label": phone["text"],
                    "start_secs": phone["start"] + offset,
                    "end_secs": phone["end"] + offset,
                }
            )
    return found


# Lightning picks Apple MPS automatically, but SOFA builds the mel extractor
# on CPU unless CUDA is present. Mixing those devices raises
# "Placeholder storage has not been allocated on MPS device".
MAC_CPU_LAUNCHER = r"""
import runpy
import sys

script = sys.argv[1]
sys.argv = sys.argv[1:]

def _force_cpu(module):
    original = module.Trainer

    class Trainer(original):
        def __init__(self, *args, **kwargs):
            kwargs["accelerator"] = "cpu"
            kwargs["devices"] = 1
            super().__init__(*args, **kwargs)

    module.Trainer = Trainer

try:
    import lightning.pytorch as pl
    _force_cpu(pl)
except Exception:
    pass
try:
    import pytorch_lightning as legacy
    _force_cpu(legacy)
except Exception:
    pass
runpy.run_path(script, run_name="__main__")
"""


def run_sofa(args: argparse.Namespace, work: Path, model: Path | None = None, dictionary: Path | None = None) -> None:
    sofa = Path(args.sofa_dir)
    model = Path(args.model) if model is None else model
    dictionary = Path(args.dictionary) if dictionary is None else dictionary
    if model.suffix.lower() == ".onnx":
        script = sofa / "onnx_infer.py"
        command = [
            sys.executable,
            str(script),
            "--onnx",
            str(model),
            "--folder",
            str(work),
            "--dictionary",
            str(dictionary),
            "--in_format",
            "lab",
            "--out_formats",
            "textgrid",
            "--save_confidence",
        ]
    else:
        script = sofa / "infer.py"
        command = [
            sys.executable,
            str(script),
            "--ckpt",
            str(model),
            "--folder",
            str(work),
            "--dictionary",
            str(dictionary),
            "--in_format",
            "lab",
            "--out_formats",
            "textgrid",
            "--save_confidence",
            "--mode",
            "force",
        ]
        if sys.platform == "darwin":
            command = [sys.executable, "-c", MAC_CPU_LAUNCHER, str(script), *command[2:]]
    if not script.is_file():
        raise SystemExit(f"missing {script}")
    log(" ".join(command[:3] if sys.platform == "darwin" and script.name == "infer.py" else command))
    completed = subprocess.run(command, cwd=str(sofa))
    if completed.returncode != 0:
        raise SystemExit(f"SOFA exited with {completed.returncode}")


def repair_collapsed_syllables(syllables: list[dict]) -> None:
    """Give a collapsed syllable enough time that the next character is not painted on top of it."""
    min_secs = 0.14
    keep_secs = 0.04
    for index, syllable in enumerate(syllables):
        start = float(syllable["start_secs"])
        end = max(float(syllable["end_secs"]), start)
        next_start = float(syllables[index + 1]["start_secs"]) if index + 1 < len(syllables) else None
        too_short = end - start < min_secs
        next_too_close = next_start is not None and next_start + 1e-6 < start + min_secs
        if not too_short and not next_too_close:
            syllable["end_secs"] = end
            continue
        if index + 1 < len(syllables):
            nxt = syllables[index + 1]
            limit = max(float(nxt["end_secs"]), float(nxt["start_secs"]))
            room = max(limit - start, 0.0)
            take = min(min_secs, max(room - keep_secs, keep_secs))
            boundary = min(max(start + take, start), limit - keep_secs)
            end = max(boundary, start)
            if float(nxt["start_secs"]) < boundary:
                nxt["start_secs"] = boundary
            if float(nxt["end_secs"]) < float(nxt["start_secs"]):
                nxt["end_secs"] = nxt["start_secs"]
        elif too_short:
            end = start + min_secs
        syllable["end_secs"] = max(end, start)


def fit_phones_to_word(syllable: dict) -> None:
    """Scale a word's phoneme times into the word bounds.

    SOFA writes the word tier and the phone tier separately, so a phone can
    start a little before its word or end after it. Scaling keeps every phone
    inside the word, in order, without dropping any.
    """
    phones = syllable["phones"]
    if not phones:
        return
    start = float(syllable["start_secs"])
    end = float(syllable["end_secs"])
    lo = min(float(phone["start_secs"]) for phone in phones)
    hi = max(float(phone["end_secs"]) for phone in phones)
    if lo >= start - 1e-9 and hi <= end + 1e-9:
        return
    span = hi - lo
    target = end - start
    if span <= 1e-9 or target <= 1e-9:
        for index, phone in enumerate(phones):
            step = target / max(len(phones), 1)
            phone["start_secs"] = start + step * index
            phone["end_secs"] = start + step * (index + 1)
        return
    scale = target / span
    for phone in phones:
        phone["start_secs"] = start + (float(phone["start_secs"]) - lo) * scale
        phone["end_secs"] = start + (float(phone["end_secs"]) - lo) * scale
    phones[-1]["end_secs"] = end


def fit_all_phones_to_words(syllables: list[dict]) -> None:
    for syllable in syllables:
        fit_phones_to_word(syllable)


def write_outputs(path_align: Path, path_grid: Path, syllables: list[dict], duration: float) -> None:
    repair_collapsed_syllables(syllables)
    fit_all_phones_to_words(syllables)
    align = {
        "version": 1,
        "source_stem": "vocals",
        "aligner": "sofa",
        "offset_secs": 0.0,
        "syllables": syllables,
    }
    path_align.write_text(json.dumps(align, ensure_ascii=False, indent=2), encoding="utf-8")

    def tier(name: str, items: list[tuple[float, float, str]]) -> str:
        covered = []
        cursor = 0.0
        for start, end, label in items:
            start = max(start, cursor)
            end = max(end, start)
            if end <= cursor:
                continue
            if start > cursor + 1e-4:
                covered.append((cursor, start, ""))
            covered.append((start, end, label))
            cursor = end
        if duration > cursor + 1e-4:
            covered.append((cursor, duration, ""))
        lines = [
            "        class = \"IntervalTier\"",
            f"        name = \"{name}\"",
            "        xmin = 0",
            f"        xmax = {duration}",
            f"        intervals: size = {len(covered)}",
        ]
        for index, (start, end, label) in enumerate(covered, start=1):
            safe = label.replace('"', '""')
            lines.extend(
                [
                    f"        intervals [{index}]:",
                    f"            xmin = {start}",
                    f"            xmax = {end}",
                    f"            text = \"{safe}\"",
                ]
            )
        return "\n".join(lines)

    words = [(item["start_secs"], item["end_secs"], item["text"]) for item in syllables]
    pinyin = [
        (
            item["start_secs"],
            item["end_secs"],
            f"{item['pinyin']}{item['tone']}" if item.get("tone") else item["pinyin"],
        )
        for item in syllables
    ]
    phones = []
    for item in syllables:
        for phone in item["phones"]:
            phones.append((phone["start_secs"], phone["end_secs"], phone["label"]))
    body = [
        'File type = "ooTextFile"',
        'Object class = "TextGrid"',
        "",
        "xmin = 0",
        f"xmax = {duration}",
        "tiers? <exists>",
        "size = 3",
        "item []:",
        "    item [1]:",
        tier("WD", words),
        "    item [2]:",
        tier("PY", pinyin),
        "    item [3]:",
        tier("phones", phones),
    ]
    path_grid.write_text("\n".join(body) + "\n", encoding="utf-8")


def main() -> None:
    args = parse_args()
    vocals = Path(args.vocals)
    lyrics = Path(args.lyrics)
    work = Path(args.work_dir)
    if work.exists():
        shutil.rmtree(work)
    work.mkdir(parents=True)
    duration = wav_duration(vocals)
    zh_dictionary = load_dictionary(Path(args.dictionary))
    english_dictionary_path = Path(args.english_dictionary) if args.english_dictionary else None
    en_dictionary = load_dictionary(english_dictionary_path) if english_dictionary_path and english_dictionary_path.is_file() else set()
    segments = parse_lyrics(read_text(lyrics), duration, args.time_shift)
    bounds = padded_bounds(segments, duration)
    prepared = {"zh": [], "en": []}
    for index, (segment, (start, end)) in enumerate(zip(segments, bounds)):
        language = line_language(segment["text"])
        if language == "en":
            if not en_dictionary:
                raise SystemExit("English lyrics need the English SOFA dictionary")
            tokens = english_tokens(segment["text"], en_dictionary)
        else:
            tokens = line_tokens(segment["text"], zh_dictionary)
        if not tokens:
            log(f"skip empty line {index}")
            continue
        stem = f"line{index:03d}"
        folder = work / language
        folder.mkdir(parents=True, exist_ok=True)
        slice_wav(vocals, folder / f"{stem}.wav", start, end)
        (folder / f"{stem}.lab").write_text(" ".join(token["lab"] for token in tokens) + "\n", encoding="utf-8")
        prepared[language].append(
            {"stem": stem, "offset": start, "line_idx": segment["line_idx"], "tokens": tokens, "folder": folder}
        )
        log(f"{language} {stem} {start:.3f}-{end:.3f} {' '.join(token['lab'] for token in tokens)}")
    if not prepared["zh"] and not prepared["en"]:
        raise SystemExit("no lyric syllables to align")
    if prepared["en"]:
        english_model = Path(args.english_model) if args.english_model else None
        if english_model is None or not english_model.is_file():
            raise SystemExit("English lyrics need the English SOFA model")
    if args.prepare_only:
        log(f"prepared {len(prepared['zh']) + len(prepared['en'])} segments")
        return

    if prepared["zh"]:
        run_sofa(args, work / "zh")
    if prepared["en"]:
        run_sofa(args, work / "en", Path(args.english_model), english_dictionary_path)
    syllables = []
    for language in ("zh", "en"):
        for segment in prepared[language]:
            grid = segment["folder"] / "TextGrid" / f"{segment['stem']}.TextGrid"
            if not grid.is_file():
                log(f"skip {segment['stem']}: missing SOFA output")
                continue
            tiers = parse_textgrid(grid)
            words = [item for item in tiers.get("words", []) if not is_silence(item["text"])]
            phones = tiers.get("phones", [])
            tokens = segment["tokens"]
            if len(words) != len(tokens):
                log(f"{segment['stem']}: SOFA words {len(words)} != lyrics {len(tokens)}")
            count = min(len(words), len(tokens))
            for index in range(count):
                token = tokens[index]
                word = words[index]
                start = word["start"] + segment["offset"]
                end = word["end"] + segment["offset"]
                syllables.append(
                    {
                        "index": len(syllables),
                        "line_idx": segment["line_idx"],
                        "text": token["text"],
                        "pinyin": token["pinyin"],
                        "tone": token["tone"],
                        "start_secs": start,
                        "end_secs": end,
                        "confidence": None,
                        "phones": phones_inside(phones, word["start"], word["end"], segment["offset"]),
                    }
                )
    syllables.sort(key=lambda item: (item["start_secs"], item["line_idx"], item["index"]))
    for index, item in enumerate(syllables):
        item["index"] = index
    if not syllables:
        raise SystemExit("SOFA returned no syllables")
    write_outputs(Path(args.out_align), Path(args.out_textgrid), syllables, duration)
    log(f"wrote {len(syllables)} syllables")
    if not args.keep_work:
        shutil.rmtree(work, ignore_errors=True)


if __name__ == "__main__":
    main()
