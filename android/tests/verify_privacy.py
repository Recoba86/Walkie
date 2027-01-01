#!/usr/bin/env python3
"""Automated local privacy and packaging regression checks for the Walkie Android APK.

Usage (from android/):
    python3 tests/verify_privacy.py path/to/app.apk

Uses only the Python standard library plus an installed Android SDK ``aapt``
(or ``aapt2`` fallback) discovered from environment variables, ``local.properties``,
``PATH``, or standard Android SDK ``build-tools`` locations.
"""

from __future__ import annotations

import argparse
from contextlib import ExitStack
from dataclasses import dataclass, field
import gzip
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import struct
import subprocess
import sys
import zipfile
import zlib


ANDROID_NS = "http://schemas.android.com/apk/res/android"

ALLOWED_PERMISSIONS: frozenset[str] = frozenset(
    {
        "android.permission.RECORD_AUDIO",
        "android.permission.SYSTEM_ALERT_WINDOW",
        "android.permission.FOREGROUND_SERVICE",
        "android.permission.FOREGROUND_SERVICE_MICROPHONE",
        "android.permission.POST_NOTIFICATIONS",
    }
)
FORBIDDEN_INTERNET_PERMISSION = "android.permission.INTERNET"

MIN_REQUIRED_API = 33
PROTECTION_SIGNATURE = 0x2

BIND_ACCESSIBILITY_SERVICE_PERMISSION = "android.permission.BIND_ACCESSIBILITY_SERVICE"
ACCESSIBILITY_SERVICE_ACTION = "android.accessibilityservice.AccessibilityService"
ACCESSIBILITY_META_DATA_NAME = "android.accessibilityservice"

MAIN_ACTION = "android.intent.action.MAIN"
LAUNCHER_CATEGORY = "android.intent.category.LAUNCHER"
PROCESS_TEXT_ACTION = "android.intent.action.PROCESS_TEXT"
DEFAULT_CATEGORY = "android.intent.category.DEFAULT"
TEXT_PLAIN_MIME_TYPE = "text/plain"

MAIN_ACTIVITY = ("activity", "app.walkie.android.MainActivity")
DICTATION_SERVICE = ("service", "app.walkie.android.DictationService")
DIRECT_INPUT_SERVICE = ("service", "app.walkie.android.DirectInputService")
TEXT_EDITOR_ACTIVITY = ("activity", "app.walkie.android.TextEditorActivity")
COMPONENT_TAGS: frozenset[str] = frozenset(
    {"activity", "activity-alias", "receiver", "service", "provider"}
)
VALID_FLAVORS: frozenset[str] = frozenset({"full", "clipboard", "connected", "assisted"})
INTERNET_FLAVORS: frozenset[str] = frozenset({"connected", "assisted"})
ACCESSIBILITY_FLAVORS: frozenset[str] = frozenset({"full", "assisted"})
TEXT_EDITOR_FLAVORS: frozenset[str] = frozenset({"connected", "assisted"})
NON_ACCESSIBILITY_FLAVORS: frozenset[str] = frozenset({"clipboard", "connected"})

SURROUNDING_TEXT_METHOD = "getSurroundingText"
SURROUNDING_TEXT_TYPE = "Landroid/view/inputmethod/SurroundingText;"

FORBIDDEN_READ_TYPES: frozenset[str] = frozenset(
    {
        "Landroid/view/accessibility/AccessibilityWindowInfo;",
        "Landroid/content/ClipboardManager$OnPrimaryClipChangedListener;",
    }
)
FORBIDDEN_READ_METHODS: frozenset[str] = frozenset(
    {
        "getRootInActiveWindow",
        "getWindows",
        "getWindowsOnAllDisplays",
        "takeScreenshot",
        "takeScreenshotOfWindow",
        "dispatchGesture",
        "getPrimaryClip",
        "getPrimaryClipDescription",
        "hasPrimaryClip",
        "addPrimaryClipChangedListener",
        "getTextBeforeCursor",
        "getTextAfterCursor",
        "getExtractedText",
    }
)
FORBIDDEN_CLIPBOARD_METHODS: frozenset[str] = frozenset({"getText", "hasText"})
FORBIDDEN_ACCESSIBILITY_EVENT_TYPES: frozenset[str] = frozenset(
    {
        "Landroid/view/accessibility/AccessibilityEvent;",
        "Landroid/view/accessibility/AccessibilityRecord;",
    }
)

DATA_EXTRACTION_SECTIONS: tuple[str, ...] = ("cloud-backup", "device-transfer")
REQUIRED_DATA_EXTRACTION_EXCLUDES: frozenset[str] = frozenset(
    {
        "root",
        "file",
        "database",
        "sharedpref",
        "external",
        "device_root",
        "device_file",
        "device_database",
        "device_sharedpref",
    }
)

FLAG_INPUT_METHOD_EDITOR = 0x00008000
ACCESSIBILITY_FLAG_NAMES: dict[int, str] = {
    0x00000001: "DEFAULT",
    0x00000002: "FLAG_INCLUDE_NOT_IMPORTANT_VIEWS",
    0x00000004: "FLAG_REQUEST_TOUCH_EXPLORATION_MODE",
    0x00000008: "FLAG_REQUEST_ENHANCED_WEB_ACCESSIBILITY",
    0x00000010: "FLAG_REPORT_VIEW_IDS",
    0x00000020: "FLAG_REQUEST_FILTER_KEY_EVENTS",
    0x00000040: "FLAG_RETRIEVE_INTERACTIVE_WINDOWS",
    0x00000080: "FLAG_ENABLE_ACCESSIBILITY_VOLUME",
    0x00000100: "FLAG_REQUEST_ACCESSIBILITY_BUTTON",
    0x00000200: "FLAG_REQUEST_FINGERPRINT_GESTURES",
    0x00000400: "FLAG_REQUEST_SHORTCUT_WARNING_DIALOG_SPOKEN_FEEDBACK",
    0x00000800: "FLAG_SERVICE_HANDLES_DOUBLE_TAP",
    0x00001000: "FLAG_REQUEST_MULTI_FINGER_GESTURES",
    0x00002000: "FLAG_REQUEST_2_FINGER_PASSTHROUGH",
    0x00004000: "FLAG_SEND_MOTION_EVENTS",
    0x00008000: "FLAG_INPUT_METHOD_EDITOR",
}

FORBIDDEN_ACCESSIBILITY_CAPABILITIES: tuple[str, ...] = (
    "canRetrieveWindowContent",
    "canRequestFilterKeyEvents",
    "canTakeScreenshot",
    "canPerformGestures",
    "canRequestTouchExplorationMode",
    "canRequestEnhancedWebAccessibility",
    "canRequestFingerprintGestures",
    "canControlMagnification",
)

NATIVE_LIB_ENTRY = "lib/arm64-v8a/libwalkie_asr.so"
PAGE_ALIGNMENT = 4096
ELF_CLASS_64 = 2
ELF_DATA_LSB = 1
ELF_TYPE_DYN = 3
ELF_MACHINE_AARCH64 = 183

MODELS_PREFIX = "assets/models/"
MODEL_READ_CHUNK_BYTES = 64 * 1024

FA_TZF_ENTRY = "assets/models/fa.tzf"
FA_GZ_ENTRY = "assets/models/fa.tzf.gz"
# Pinned from PersianRecognizer.ASR_MODEL (tinyasr rev 169abbc3984a909935e89b4b538fa70844863233)
EXPECTED_FA_TZF_BYTES = 40_114_515
EXPECTED_FA_TZF_SHA256 = "a80a02ad9ebf8d07b44ab748f7117a76406dab060b4db24d919095e4aab18d8e"

VAD_ONNX_ENTRY = "assets/models/silero_vad.onnx"
VAD_GZ_ENTRY = "assets/models/silero_vad.onnx.gz"
# Pinned from PersianRecognizer.VAD_MODEL (tinyasr rev 169abbc3984a909935e89b4b538fa70844863233)
EXPECTED_VAD_ONNX_BYTES = 2_204_103
EXPECTED_VAD_ONNX_SHA256 = "f6f4407b41e05e277e7f5cfd9b9ae957b1dfe763c6076a934734c0b448e09b31"


@dataclass(frozen=True)
class ModelAssetSpec:
    check_name: str
    label: str
    unpacked_entry: str
    gz_entry: str
    expected_bytes: int
    expected_sha256: str


PERSIAN_MODEL_SPEC = ModelAssetSpec(
    check_name="persian_model_asset",
    label="Persian ASR model",
    unpacked_entry=FA_TZF_ENTRY,
    gz_entry=FA_GZ_ENTRY,
    expected_bytes=EXPECTED_FA_TZF_BYTES,
    expected_sha256=EXPECTED_FA_TZF_SHA256,
)

VAD_MODEL_SPEC = ModelAssetSpec(
    check_name="vad_model_asset",
    label="Silero VAD model",
    unpacked_entry=VAD_ONNX_ENTRY,
    gz_entry=VAD_GZ_ENTRY,
    expected_bytes=EXPECTED_VAD_ONNX_BYTES,
    expected_sha256=EXPECTED_VAD_ONNX_SHA256,
)


class ToolError(RuntimeError):
    """Raised when a required external tool or input APK cannot be inspected."""


@dataclass
class CheckResult:
    name: str
    passed: bool
    details: list[str] = field(default_factory=list)


@dataclass
class XmlAttr:
    namespace: str
    name: str
    res_id: int | None
    raw_value: str


@dataclass
class XmlNode:
    tag: str
    indent: int
    attrs: list[XmlAttr] = field(default_factory=list)
    children: list[XmlNode] = field(default_factory=list)

    def get_attr(self, local_name: str, *, android_only: bool = True) -> XmlAttr | None:
        for attr in self.attrs:
            if attr.name != local_name:
                continue
            if android_only and attr.namespace not in ("", "android", ANDROID_NS):
                continue
            return attr
        return None

    def find_children(self, tag: str) -> list[XmlNode]:
        return [child for child in self.children if child.tag == tag]

    def iter_descendants(self, tag: str | None = None) -> list[XmlNode]:
        out: list[XmlNode] = []
        stack = list(reversed(self.children))
        while stack:
            node = stack.pop()
            if tag is None or node.tag == tag:
                out.append(node)
            stack.extend(reversed(node.children))
        return out


@dataclass
class ResourceTable:
    id_to_paths: dict[int, list[str]] = field(default_factory=dict)
    id_to_refs: dict[int, list[tuple[str, str | int]]] = field(default_factory=dict)
    name_to_id: dict[str, int] = field(default_factory=dict)

    def resolve_paths(self, ref: tuple[str, str | int]) -> list[str]:
        """Resolve a resource reference (@0x... or @type/name) to APK file paths."""
        resolved: list[str] = []
        seen_ids: set[int] = set()
        queue: list[tuple[str, str | int]] = [ref]
        while queue:
            kind, value = queue.pop(0)
            res_id: int | None = None
            if kind == "id" and isinstance(value, int):
                res_id = value
            elif kind == "name" and isinstance(value, str):
                res_id = self.name_to_id.get(value)
                if res_id is None and ":" in value:
                    res_id = self.name_to_id.get(value.split(":", 1)[1])
            if res_id is None or res_id in seen_ids:
                continue
            seen_ids.add(res_id)
            for path in self.id_to_paths.get(res_id, []):
                if path not in resolved:
                    resolved.append(path)
            for next_ref in self.id_to_refs.get(res_id, []):
                queue.append(next_ref)
        return resolved


def _version_sort_key(name: str) -> tuple[int, ...]:
    nums = [int(part) for part in re.findall(r"\d+", name)]
    return tuple(nums) if nums else (0,)


def _read_local_properties_sdk_dir() -> list[Path]:
    candidates: list[Path] = []
    search_dirs = [Path.cwd(), Path(__file__).resolve().parent.parent]
    seen: set[Path] = set()
    for base in search_dirs:
        prop = base / "local.properties"
        if prop in seen or not prop.is_file():
            continue
        seen.add(prop)
        try:
            text = prop.read_text(encoding="utf-8", errors="replace")
        except OSError:
            continue
        for raw_line in text.splitlines():
            line = raw_line.strip()
            if not line or line.startswith("#") or not line.startswith("sdk.dir"):
                continue
            _, sep, val = line.partition("=")
            if not sep:
                continue
            val = val.strip().replace(r"\:", ":").replace(r"\\", "\\")
            if val:
                candidates.append(Path(val))
    return candidates


def _candidate_sdk_roots() -> list[Path]:
    roots: list[Path] = []
    for env_key in ("ANDROID_HOME", "ANDROID_SDK_ROOT", "ANDROID_SDK_HOME"):
        val = os.environ.get(env_key)
        if val:
            roots.append(Path(val).expanduser())
    roots.extend(_read_local_properties_sdk_dir())
    roots.extend(
        [
            Path.home() / "Library" / "Android" / "sdk",
            Path("/opt/homebrew/share/android-commandlinetools"),
            Path("/usr/local/share/android-commandlinetools"),
            Path("/usr/local/share/android-sdk"),
            Path.home() / "Android" / "Sdk",
        ]
    )
    unique: list[Path] = []
    seen: set[Path] = set()
    for root in roots:
        try:
            resolved = root.resolve()
        except OSError:
            resolved = root
        if resolved not in seen:
            seen.add(resolved)
            unique.append(resolved)
    return unique


def _find_in_build_tools(tool_name: str, sdk_roots: list[Path]) -> Path | None:
    exe_names = [tool_name]
    if os.name == "nt":
        exe_names = [f"{tool_name}.exe", tool_name]
    for root in sdk_roots:
        bt_dir = root / "build-tools"
        if not bt_dir.is_dir():
            continue
        versions = [p for p in bt_dir.iterdir() if p.is_dir()]
        versions.sort(key=lambda p: _version_sort_key(p.name), reverse=True)
        for ver_dir in versions:
            for exe in exe_names:
                candidate = ver_dir / exe
                if candidate.is_file() and os.access(candidate, os.X_OK):
                    return candidate
    return None


def find_aapt(explicit_path: str | None = None) -> tuple[Path, bool]:
    """Locate installed SDK aapt (or aapt2 fallback).

    Returns ``(binary_path, is_aapt2)``.
    """
    if explicit_path:
        p = Path(explicit_path).expanduser()
        if not (p.is_file() and os.access(p, os.X_OK)):
            raise ToolError(f"Specified aapt binary is not executable: {p}")
        return p, p.stem.lower() == "aapt2"

    for env_key, is_v2 in (("AAPT", False), ("AAPT2", True)):
        env_val = os.environ.get(env_key)
        if env_val:
            p = Path(env_val).expanduser()
            if p.is_file() and os.access(p, os.X_OK):
                return p, (is_v2 or p.stem.lower() == "aapt2")

    sdk_roots = _candidate_sdk_roots()

    # Prefer aapt (build-tools first, then PATH), then aapt2 fallback (SDK 35+).
    found = _find_in_build_tools("aapt", sdk_roots)
    if found:
        return found, False
    which_aapt = shutil.which("aapt")
    if which_aapt:
        return Path(which_aapt), False

    found_v2 = _find_in_build_tools("aapt2", sdk_roots)
    if found_v2:
        return found_v2, True
    which_aapt2 = shutil.which("aapt2")
    if which_aapt2:
        return Path(which_aapt2), True

    raise ToolError(
        "Could not locate Android SDK `aapt` (or `aapt2`). "
        "Set AAPT / ANDROID_HOME / ANDROID_SDK_ROOT or install Android SDK build-tools."
    )


class AaptRunner:
    def __init__(self, binary: Path, is_aapt2: bool) -> None:
        self.binary = binary
        self.is_aapt2 = is_aapt2
        self._resources_cache: dict[Path, ResourceTable] = {}

    def _run(self, args: list[str]) -> str:
        cmd = [str(self.binary), *args]
        try:
            proc = subprocess.run(cmd, capture_output=True, text=True, check=False)
        except OSError as exc:
            raise ToolError(f"Failed to execute {self.binary}: {exc}") from exc
        if proc.returncode != 0:
            err = (proc.stderr or proc.stdout).strip()
            raise ToolError(f"{self.binary.name} {' '.join(args)} failed (exit {proc.returncode}): {err}")
        return proc.stdout

    def dump_xmltree(self, apk_path: Path, internal_xml_path: str) -> list[XmlNode]:
        if self.is_aapt2:
            out = self._run(["dump", "xmltree", str(apk_path), "--file", internal_xml_path])
        else:
            out = self._run(["dump", "xmltree", str(apk_path), internal_xml_path])
        return parse_xmltree(out)

    def dump_permissions(self, apk_path: Path) -> tuple[str | None, set[str]]:
        out = self._run(["dump", "permissions", str(apk_path)])
        return parse_permissions_output(out)

    def dump_resources(self, apk_path: Path) -> ResourceTable:
        if apk_path in self._resources_cache:
            return self._resources_cache[apk_path]
        if self.is_aapt2:
            out = self._run(["dump", "resources", str(apk_path)])
        else:
            out = self._run(["dump", "--values", "resources", str(apk_path)])
        table = parse_resources_output(out)
        self._resources_cache[apk_path] = table
        return table


_ELEM_RE = re.compile(r"^E:\s+([^\s(]+)(?:\s+\(line=\d+\))?\s*$")
_ATTR_RE = re.compile(
    r"^A:\s+"
    r"(?:(?P<ns>https?://[^\s:=]+|[^\s:=(]+):)?"
    r"(?P<name>[^\s=(]+)"
    r"(?:\(0x(?P<resid>[0-9a-fA-F]+)\))?"
    r"=(?P<val>.*)$"
)


def parse_xmltree(text: str) -> list[XmlNode]:
    """Parse both `aapt dump xmltree` and `aapt2 dump xmltree` output."""
    roots: list[XmlNode] = []
    elem_stack: list[XmlNode] = []

    for raw_line in text.splitlines():
        if not raw_line.strip():
            continue
        indent = len(raw_line) - len(raw_line.lstrip(" "))
        stripped = raw_line.strip()

        if stripped.startswith("E: "):
            match = _ELEM_RE.match(stripped)
            if not match:
                continue
            tag = match.group(1)
            if ":" in tag:
                tag = tag.rsplit(":", 1)[1]
            node = XmlNode(tag=tag, indent=indent)
            while elem_stack and elem_stack[-1].indent >= indent:
                elem_stack.pop()
            if elem_stack:
                elem_stack[-1].children.append(node)
            else:
                roots.append(node)
            elem_stack.append(node)
        elif stripped.startswith("A: "):
            if not elem_stack:
                continue
            match = _ATTR_RE.match(stripped)
            if not match:
                continue
            ns = match.group("ns") or ""
            name = match.group("name")
            resid_hex = match.group("resid")
            res_id = int(resid_hex, 16) if resid_hex else None
            val = match.group("val").strip()
            elem_stack[-1].attrs.append(XmlAttr(namespace=ns, name=name, res_id=res_id, raw_value=val))
        # Namespace (N:) and text (C:) lines do not affect structural checks.

    return roots


_PERM_USES_RE = re.compile(r"^uses-permission(?:-[a-z0-9-]+)?:\s+name='([^']+)'")


def parse_permissions_output(text: str) -> tuple[str | None, set[str]]:
    package_name: str | None = None
    perms: set[str] = set()
    for raw_line in text.splitlines():
        line = raw_line.strip()
        if line.startswith("package:"):
            pkg = line.split(":", 1)[1].strip()
            if pkg:
                package_name = pkg
        else:
            m = _PERM_USES_RE.match(line)
            if m:
                perms.add(m.group(1))
    return package_name, perms


_AAPT_RES_DECL_RE = re.compile(r"^\s*resource\s+0x([0-9a-fA-F]+)\s+([^\s:]+):([^\s:]+)")
_AAPT2_RES_DECL_RE = re.compile(r"^\s*resource\s+0x([0-9a-fA-F]+)\s+([^\s:]+/[^\s:]+)")
_AAPT_STRING_VAL_RE = re.compile(r'^\s*\(string(?:8|16)\)\s+"((?:\\.|[^"\\])*)"')
_AAPT_REF_VAL_RE = re.compile(r"^\s*\(reference\)\s+0x([0-9a-fA-F]+)")
_AAPT2_FILE_VAL_RE = re.compile(r"^\s*\([^)]*\)\s+\(file\)\s+(\S+)")
_AAPT2_REF_VAL_RE = re.compile(r"^\s*\([^)]*\)\s+@(\S+)")


def _unescape_quoted(raw: str) -> str:
    return (
        raw.replace(r"\\", "\x00")
        .replace(r"\"", '"')
        .replace(r"\n", "\n")
        .replace(r"\t", "\t")
        .replace("\x00", "\\")
    )


def parse_resources_output(text: str) -> ResourceTable:
    """Parse resource ID -> file path mappings from `aapt --values` or `aapt2`."""
    table = ResourceTable()
    current_id: int | None = None

    for raw_line in text.splitlines():
        m_aapt = _AAPT_RES_DECL_RE.match(raw_line)
        if m_aapt:
            res_id = int(m_aapt.group(1), 16)
            pkg = m_aapt.group(2)
            type_and_name = m_aapt.group(3)
            current_id = res_id
            table.name_to_id[type_and_name] = res_id
            table.name_to_id[f"{pkg}:{type_and_name}"] = res_id
            continue

        m_aapt2 = _AAPT2_RES_DECL_RE.match(raw_line)
        if m_aapt2:
            res_id = int(m_aapt2.group(1), 16)
            type_and_name = m_aapt2.group(2)
            current_id = res_id
            table.name_to_id[type_and_name] = res_id
            continue

        if current_id is None:
            continue

        m_str = _AAPT_STRING_VAL_RE.match(raw_line)
        if m_str:
            path = _unescape_quoted(m_str.group(1))
            paths = table.id_to_paths.setdefault(current_id, [])
            if path not in paths:
                paths.append(path)
            continue

        m_file = _AAPT2_FILE_VAL_RE.match(raw_line)
        if m_file:
            path = m_file.group(1)
            paths = table.id_to_paths.setdefault(current_id, [])
            if path not in paths:
                paths.append(path)
            continue

        m_ref = _AAPT_REF_VAL_RE.match(raw_line)
        if m_ref:
            ref_id = int(m_ref.group(1), 16)
            table.id_to_refs.setdefault(current_id, []).append(("id", ref_id))
            continue

        m_ref2 = _AAPT2_REF_VAL_RE.match(raw_line)
        if m_ref2:
            ref_target = m_ref2.group(1)
            if ref_target.lower().startswith("0x"):
                table.id_to_refs.setdefault(current_id, []).append(("id", int(ref_target, 16)))
            else:
                table.id_to_refs.setdefault(current_id, []).append(("name", ref_target))
            continue

        stripped = raw_line.strip()
        if stripped.startswith(("Package ", "type ", "config ", "spec resource ")):
            current_id = None

    return table


_QUOTED_STR_RE = re.compile(r'^"((?:\\.|[^"\\])*)"(?:\s+\(Raw:\s+"(?:\\.|[^"\\])*"\))?$')
_TYPED_VAL_RE = re.compile(r"^\(type\s+0x([0-9a-fA-F]+)\)(.+)$")


def parse_xml_str(raw_value: str) -> str | None:
    m = _QUOTED_STR_RE.match(raw_value)
    if m:
        return _unescape_quoted(m.group(1))
    return None


def parse_xml_bool(raw_value: str) -> bool | None:
    lowered = raw_value.strip().lower()
    if lowered == "true":
        return True
    if lowered == "false":
        return False
    m = _TYPED_VAL_RE.match(raw_value.strip())
    if m:
        vtype = int(m.group(1), 16)
        vbody = m.group(2).strip()
        if vtype == 0x12:  # TYPE_INT_BOOLEAN
            try:
                return int(vbody, 0) != 0
            except ValueError:
                return None
    s = parse_xml_str(raw_value)
    if s is not None:
        if s.lower() == "true":
            return True
        if s.lower() == "false":
            return False
    return None


def parse_xml_int(raw_value: str) -> int | None:
    text = raw_value.strip()
    m = _TYPED_VAL_RE.match(text)
    if m:
        vtype = int(m.group(1), 16)
        if vtype in (0x10, 0x11):  # TYPE_INT_DEC, TYPE_INT_HEX
            text = m.group(2).strip()
        else:
            return None
    if re.fullmatch(r"-?0x[0-9a-fA-F]+", text):
        return int(text, 16)
    if re.fullmatch(r"-?\d+", text):
        return int(text, 10)
    s = parse_xml_str(raw_value)
    if s is not None:
        s_clean = s.strip()
        if re.fullmatch(r"-?0x[0-9a-fA-F]+", s_clean):
            return int(s_clean, 16)
        if re.fullmatch(r"-?\d+", s_clean):
            return int(s_clean, 10)
    return None


def parse_xml_ref(raw_value: str) -> tuple[str, str | int] | None:
    text = raw_value.strip()
    if text.startswith("@"):
        target = text[1:]
        if re.fullmatch(r"0x[0-9a-fA-F]+", target):
            return ("id", int(target, 16))
        if "/" in target:
            return ("name", target)
        return None
    m = _TYPED_VAL_RE.match(text)
    if m and int(m.group(1), 16) == 0x01:  # TYPE_REFERENCE
        vbody = m.group(2).strip()
        if re.fullmatch(r"0x[0-9a-fA-F]+", vbody):
            return ("id", int(vbody, 16))
    return None


def decode_accessibility_flags(mask: int) -> list[str]:
    u32 = mask & 0xFFFFFFFF
    names: list[str] = []
    remaining = u32
    for bit, name in sorted(ACCESSIBILITY_FLAG_NAMES.items()):
        if u32 & bit:
            names.append(f"{name}(0x{bit:x})")
            remaining &= ~bit
    if remaining:
        for shift in range(32):
            bit = 1 << shift
            if remaining & bit:
                names.append(f"UNKNOWN_FLAG(0x{bit:x})")
    return names


def _find_manifest_root(roots: list[XmlNode]) -> XmlNode:
    for node in roots:
        if node.tag == "manifest":
            return node
    raise ToolError("AndroidManifest.xml does not contain a root <manifest> element.")


def check_permissions(
    manifest: XmlNode,
    aapt_pkg: str | None,
    aapt_perms: set[str],
    connected: bool = False,
) -> list[CheckResult]:
    pkg_attr = manifest.get_attr("package", android_only=False)
    package_name = (parse_xml_str(pkg_attr.raw_value) if pkg_attr else None) or aapt_pkg or ""

    declared_permissions: dict[str, int | None] = {}
    for perm_node in manifest.find_children("permission"):
        name_attr = perm_node.get_attr("name")
        perm_name = parse_xml_str(name_attr.raw_value) if name_attr else None
        if not perm_name:
            continue
        level_attr = perm_node.get_attr("protectionLevel")
        level_val = parse_xml_int(level_attr.raw_value) if level_attr else 0
        declared_permissions[perm_name] = level_val

    xml_perms: set[str] = set()
    malformed: list[str] = []
    for tag in ("uses-permission", "uses-permission-sdk-23"):
        for node in manifest.find_children(tag):
            name_attr = node.get_attr("name")
            perm_name = parse_xml_str(name_attr.raw_value) if name_attr else None
            if not perm_name:
                malformed.append(f"<{tag}> missing string android:name")
            else:
                xml_perms.add(perm_name)

    requested = xml_perms | aapt_perms

    # Internet belongs only in the explicitly selected API variant.
    has_internet = FORBIDDEN_INTERNET_PERMISSION in requested
    internet_result = CheckResult(
        name="api_internet_permission" if connected else "no_internet_permission",
        passed=has_internet == connected,
        details=[f"INTERNET expected={connected}, present={has_internet}"],
    )

    # 2. Strict requested permissions allowlist
    disallowed: list[str] = []
    allowed_own_sig: list[str] = []
    for perm in sorted(requested):
        if perm in ALLOWED_PERMISSIONS or (connected and perm == FORBIDDEN_INTERNET_PERMISSION):
            continue
        is_own_pkg_perm = bool(package_name) and perm.startswith(f"{package_name}.")
        prot_level = declared_permissions.get(perm)
        if is_own_pkg_perm and prot_level == PROTECTION_SIGNATURE:
            allowed_own_sig.append(perm)
            continue
        if is_own_pkg_perm and perm in declared_permissions:
            disallowed.append(
                f"{perm} (own permission protectionLevel={prot_level!r}, must be signature=0x2)"
            )
        else:
            disallowed.append(perm)

    allowlist_failures = malformed + [f"Disallowed permission: {p}" for p in disallowed]
    if allowlist_failures:
        allowlist_details = allowlist_failures
    else:
        allowlist_details = [f"Requested ({len(requested)}): {', '.join(sorted(requested)) or '(none)'}"]
        if allowed_own_sig:
            allowlist_details.append(f"Own signature permission(s): {', '.join(allowed_own_sig)}")

    allowlist_result = CheckResult(
        name="permissions_allowlist",
        passed=not allowlist_failures,
        details=allowlist_details,
    )
    return [internet_result, allowlist_result]


def check_api_level(manifest: XmlNode) -> CheckResult:
    uses_sdks = manifest.find_children("uses-sdk")
    if not uses_sdks:
        return CheckResult(
            name="api_level_33_plus",
            passed=False,
            details=["Missing <uses-sdk> in AndroidManifest.xml (defaults to API 1)"],
        )

    failures: list[str] = []
    min_sdk: int | None = None
    target_sdk: int | None = None
    for node in uses_sdks:
        min_attr = node.get_attr("minSdkVersion")
        if min_attr is not None:
            min_sdk = parse_xml_int(min_attr.raw_value)
            if min_sdk is None:
                failures.append(f"Unparseable minSdkVersion={min_attr.raw_value!r}")
        target_attr = node.get_attr("targetSdkVersion")
        if target_attr is not None:
            target_sdk = parse_xml_int(target_attr.raw_value)
            if target_sdk is None:
                failures.append(f"Unparseable targetSdkVersion={target_attr.raw_value!r}")

    if min_sdk is None:
        failures.append("minSdkVersion is missing (must be >= 33)")
    elif min_sdk < MIN_REQUIRED_API:
        failures.append(f"minSdkVersion={min_sdk} is below required API {MIN_REQUIRED_API}")

    if target_sdk is None:
        failures.append("targetSdkVersion is missing (must be >= 33)")
    elif target_sdk < MIN_REQUIRED_API:
        failures.append(f"targetSdkVersion={target_sdk} is below required API {MIN_REQUIRED_API}")

    if failures:
        return CheckResult(name="api_level_33_plus", passed=False, details=failures)
    return CheckResult(
        name="api_level_33_plus",
        passed=True,
        details=[f"minSdkVersion={min_sdk}, targetSdkVersion={target_sdk}"],
    )


def _find_application(manifest: XmlNode) -> XmlNode | None:
    apps = manifest.find_children("application")
    return apps[0] if apps else None


@dataclass(frozen=True)
class IntentFilterSpec:
    actions: tuple[str, ...] = ()
    categories: tuple[str, ...] = ()
    data_mime_types: tuple[str, ...] = ()

    def summary(self) -> str:
        parts: list[str] = []
        if self.actions:
            parts.append(f"action={','.join(self.actions)}")
        if self.categories:
            parts.append(f"category={','.join(self.categories)}")
        if self.data_mime_types:
            parts.append(f"mimeType={','.join(self.data_mime_types)}")
        return " ".join(parts) or "(empty)"


@dataclass(frozen=True)
class ComponentSpec:
    exported: bool
    intent_filters: tuple[IntentFilterSpec, ...] = ()


def _expected_components(flavor: str) -> dict[tuple[str, str], ComponentSpec]:
    if flavor not in VALID_FLAVORS:
        raise ValueError(f"Unsupported flavor: {flavor!r}")
    expected: dict[tuple[str, str], ComponentSpec] = {
        MAIN_ACTIVITY: ComponentSpec(
            exported=True,
            intent_filters=(
                IntentFilterSpec(
                    actions=(MAIN_ACTION,),
                    categories=(LAUNCHER_CATEGORY,),
                ),
            ),
        ),
        DICTATION_SERVICE: ComponentSpec(
            exported=False,
            intent_filters=(),
        ),
    }
    if flavor in ACCESSIBILITY_FLAVORS:
        expected[DIRECT_INPUT_SERVICE] = ComponentSpec(
            exported=True,
            intent_filters=(
                IntentFilterSpec(
                    actions=(ACCESSIBILITY_SERVICE_ACTION,),
                ),
            ),
        )
    if flavor in TEXT_EDITOR_FLAVORS:
        expected[TEXT_EDITOR_ACTIVITY] = ComponentSpec(
            exported=False,
            intent_filters=(),
        )
    return expected


def _is_android_attr(attr: XmlAttr, local_name: str) -> bool:
    return attr.name == local_name and attr.namespace in ("", "android", ANDROID_NS)


def _format_attr_name(attr: XmlAttr) -> str:
    if not attr.namespace:
        return attr.name
    if attr.namespace == ANDROID_NS:
        return f"android:{attr.name}"
    return f"{attr.namespace}:{attr.name}"


def _extract_exact_string_attr(
    key: tuple[str, str | None],
    node: XmlNode,
    expected_attr_name: str,
    failures: list[str],
) -> str | None:
    if node.children:
        child_tags = ", ".join(child.tag for child in node.children)
        failures.append(f"{key} <{node.tag}> must not have child elements (found: {child_tags})")
    unexpected_attrs = [
        _format_attr_name(attr)
        for attr in node.attrs
        if not _is_android_attr(attr, expected_attr_name)
    ]
    if unexpected_attrs:
        failures.append(
            f"{key} <{node.tag}> has unexpected attribute(s): {', '.join(unexpected_attrs)}"
        )
    matching_attrs = [attr for attr in node.attrs if _is_android_attr(attr, expected_attr_name)]
    if len(matching_attrs) != 1:
        failures.append(
            f"{key} <{node.tag}> must declare exactly one android:{expected_attr_name} "
            f"(found {len(matching_attrs)})"
        )
        return None
    value = parse_xml_str(matching_attrs[0].raw_value)
    if value is None:
        failures.append(
            f"{key} <{node.tag}> android:{expected_attr_name} must be a literal string "
            f"(got {matching_attrs[0].raw_value!r})"
        )
        return None
    return value


def _check_intent_filter(
    key: tuple[str, str | None],
    filt: XmlNode,
    spec: IntentFilterSpec,
) -> list[str]:
    failures: list[str] = []

    auto_verify_attr = filt.get_attr("autoVerify")
    if auto_verify_attr is not None and parse_xml_bool(auto_verify_attr.raw_value) is not False:
        failures.append(
            f"{key} <intent-filter> must not enable android:autoVerify "
            f"(got {auto_verify_attr.raw_value!r})"
        )

    actions: list[str] = []
    categories: list[str] = []
    mime_types: list[str] = []
    action_nodes = 0
    category_nodes = 0
    data_nodes = 0

    for child in filt.children:
        if child.tag == "action":
            action_nodes += 1
            val = _extract_exact_string_attr(key, child, "name", failures)
            if val is not None:
                actions.append(val)
        elif child.tag == "category":
            category_nodes += 1
            val = _extract_exact_string_attr(key, child, "name", failures)
            if val is not None:
                categories.append(val)
        elif child.tag == "data":
            data_nodes += 1
            if not spec.data_mime_types:
                failures.append(f"{key} <intent-filter> must not declare <data>")
            else:
                val = _extract_exact_string_attr(key, child, "mimeType", failures)
                if val is not None:
                    mime_types.append(val)
        else:
            failures.append(f"{key} <intent-filter> has unexpected child <{child.tag}>")

    if action_nodes != len(spec.actions) or sorted(actions) != sorted(spec.actions):
        failures.append(
            f"{key} <intent-filter> actions must be exactly {list(spec.actions)} "
            f"(got {actions})"
        )
    if category_nodes != len(spec.categories) or sorted(categories) != sorted(spec.categories):
        failures.append(
            f"{key} <intent-filter> categories must be exactly {list(spec.categories)} "
            f"(got {categories})"
        )
    if spec.data_mime_types and (
        data_nodes != len(spec.data_mime_types)
        or sorted(mime_types) != sorted(spec.data_mime_types)
    ):
        failures.append(
            f"{key} <intent-filter> <data> mimeTypes must be exactly {list(spec.data_mime_types)} "
            f"(got {mime_types})"
        )

    return failures


def _check_component_intent_filters(
    key: tuple[str, str | None],
    node: XmlNode,
    expected_filters: tuple[IntentFilterSpec, ...],
) -> list[str]:
    filters = node.find_children("intent-filter")
    all_descendant_filters = node.iter_descendants("intent-filter")
    failures: list[str] = []
    if len(all_descendant_filters) != len(filters):
        failures.append(f"{key} has nested <intent-filter> outside direct children")
    if len(filters) != len(expected_filters):
        failures.append(
            f"{key} must declare exactly {len(expected_filters)} <intent-filter> "
            f"(found {len(filters)})"
        )
        return failures
    for filt, spec in zip(filters, expected_filters):
        failures.extend(_check_intent_filter(key, filt, spec))
    return failures


def check_component_exposure(manifest: XmlNode, flavor: str = "full") -> CheckResult:
    """Require the exact component and intent-filter contract in merged APKs per flavor."""
    if flavor not in VALID_FLAVORS:
        return CheckResult("component_exposure", False, [f"Unsupported flavor: {flavor!r}"])
    apps = manifest.find_children("application")
    if len(apps) != 1:
        msg = "Missing <application>" if not apps else f"Expected exactly 1 <application> (found {len(apps)})"
        return CheckResult("component_exposure", False, [msg])
    app = apps[0]

    expected = _expected_components(flavor)
    failures: list[str] = []
    verified: list[str] = []

    app_component_nodes = [child for child in app.children if child.tag in COMPONENT_TAGS]
    all_component_nodes = [
        node for node in manifest.iter_descendants() if node.tag in COMPONENT_TAGS
    ]
    if len(all_component_nodes) != len(app_component_nodes):
        failures.append("Unexpected component declaration outside <application> direct children")

    for node in app_component_nodes:
        name = node.get_attr("name")
        key = (node.tag, parse_xml_str(name.raw_value) if name else None)
        if key not in expected:
            failures.append(f"Unexpected or duplicate component: {key}")
            continue
        spec = expected.pop(key)
        exported = node.get_attr("exported")
        if exported is None or parse_xml_bool(exported.raw_value) is not spec.exported:
            failures.append(f"{key} must declare android:exported={spec.exported}")
        filter_failures = _check_component_intent_filters(key, node, spec.intent_filters)
        failures.extend(filter_failures)
        if not filter_failures:
            if spec.intent_filters:
                filter_desc = "; ".join(f.summary() for f in spec.intent_filters)
                verified.append(f"{key[0]} {key[1]} (exported={spec.exported}, filter: {filter_desc})")
            else:
                verified.append(f"{key[0]} {key[1]} (exported={spec.exported}, no intent-filter)")

    failures.extend(f"Missing component: {key}" for key in expected)

    for node in manifest.iter_descendants():
        for attr in node.attrs:
            if PROCESS_TEXT_ACTION in attr.raw_value:
                failures.append(
                    f"ACTION_PROCESS_TEXT declaration is forbidden in {flavor} flavor "
                    f"(found on <{node.tag}> {_format_attr_name(attr)}={attr.raw_value!r})"
                )
            elif flavor not in TEXT_EDITOR_FLAVORS and (
                TEXT_EDITOR_ACTIVITY[1] in attr.raw_value
                or ".TextEditorActivity" in attr.raw_value
            ):
                failures.append(
                    f"TextEditorActivity declaration is forbidden in {flavor} flavor "
                    f"(found on <{node.tag}> {_format_attr_name(attr)}={attr.raw_value!r})"
                )

    return CheckResult("component_exposure", not failures, failures if failures else verified)


def check_backup_disabled(manifest: XmlNode) -> CheckResult:
    app = _find_application(manifest)
    if app is None:
        return CheckResult(name="backup_disabled", passed=False, details=["Missing <application> element"])

    failures: list[str] = []
    allow_attr = app.get_attr("allowBackup")
    if allow_attr is None:
        failures.append("android:allowBackup is omitted (Android defaults to true; must be explicitly false)")
    else:
        allow_val = parse_xml_bool(allow_attr.raw_value)
        if allow_val is not False:
            failures.append(f"android:allowBackup must be false (got {allow_attr.raw_value!r})")

    full_only_attr = app.get_attr("fullBackupOnly")
    if full_only_attr is not None:
        full_only_val = parse_xml_bool(full_only_attr.raw_value)
        if full_only_val is not False:
            failures.append(f"android:fullBackupOnly must not be true (got {full_only_attr.raw_value!r})")

    if failures:
        return CheckResult(name="backup_disabled", passed=False, details=failures)
    return CheckResult(name="backup_disabled", passed=True, details=["android:allowBackup=false"])


def _audit_data_extraction_section(xml_path: str, section_name: str, section: XmlNode) -> list[str]:
    failures: list[str] = []
    for attr in section.attrs:
        if (
            section_name == "cloud-backup"
            and not attr.namespace
            and attr.name == "disableIfNoEncryptionCapabilities"
        ):
            if parse_xml_bool(attr.raw_value) is not True:
                failures.append(
                    f"{xml_path}: <{section_name}> disableIfNoEncryptionCapabilities must be true "
                    f"if specified (got {attr.raw_value!r})"
                )
        else:
            failures.append(
                f"{xml_path}: <{section_name}> has unexpected attribute {_format_attr_name(attr)}"
            )

    excluded_domains: set[str] = set()
    for child in section.children:
        if child.tag == "include":
            failures.append(f"{xml_path}: <{section_name}> must not declare <include>")
            continue
        if child.tag != "exclude":
            failures.append(f"{xml_path}: <{section_name}> has unexpected child <{child.tag}>")
            continue
        if child.children:
            child_tags = ", ".join(c.tag for c in child.children)
            failures.append(
                f"{xml_path}: <{section_name}> <exclude> must not have child elements (found: {child_tags})"
            )

        domain_attrs: list[XmlAttr] = []
        path_attrs: list[XmlAttr] = []
        for attr in child.attrs:
            if not attr.namespace and attr.name == "domain":
                domain_attrs.append(attr)
            elif not attr.namespace and attr.name == "path":
                path_attrs.append(attr)
            else:
                failures.append(
                    f"{xml_path}: <{section_name}> <exclude> has unexpected attribute "
                    f"{_format_attr_name(attr)}"
                )

        if len(domain_attrs) != 1 or len(path_attrs) != 1:
            failures.append(
                f"{xml_path}: <{section_name}> <exclude> must declare exactly one unnamespaced "
                f"domain and path attribute (found domain={len(domain_attrs)}, path={len(path_attrs)})"
            )
            continue

        domain = parse_xml_str(domain_attrs[0].raw_value)
        path = parse_xml_str(path_attrs[0].raw_value)
        if not domain or domain != domain.strip():
            failures.append(
                f"{xml_path}: <{section_name}> <exclude> domain must be a non-empty literal string "
                f"(got {domain_attrs[0].raw_value!r})"
            )
            continue
        if path != ".":
            failures.append(
                f"{xml_path}: <{section_name}> <exclude domain={domain!r}> must use path=\".\" "
                f"to exclude the full domain (got {path_attrs[0].raw_value!r})"
            )
            continue
        if domain in excluded_domains:
            failures.append(
                f"{xml_path}: <{section_name}> declares duplicate <exclude domain={domain!r}>"
            )
            continue
        excluded_domains.add(domain)

    missing = sorted(REQUIRED_DATA_EXTRACTION_EXCLUDES - excluded_domains)
    if missing:
        failures.append(
            f"{xml_path}: <{section_name}> missing required domain exclusion(s): {', '.join(missing)}"
        )
    return failures


def _audit_data_extraction_rules_xml(xml_path: str, roots: list[XmlNode]) -> list[str]:
    if len(roots) != 1 or roots[0].tag != "data-extraction-rules":
        found = ", ".join(f"<{node.tag}>" for node in roots) or "(none)"
        return [f"{xml_path}: expected single <data-extraction-rules> root element (found: {found})"]

    root = roots[0]
    failures: list[str] = []
    if root.attrs:
        extra = ", ".join(_format_attr_name(attr) for attr in root.attrs)
        failures.append(f"{xml_path}: <data-extraction-rules> has unexpected attribute(s): {extra}")

    sections: dict[str, list[XmlNode]] = {name: [] for name in DATA_EXTRACTION_SECTIONS}
    for child in root.children:
        if child.tag in sections:
            sections[child.tag].append(child)
        else:
            failures.append(f"{xml_path}: <data-extraction-rules> has unexpected child <{child.tag}>")

    for section_name in DATA_EXTRACTION_SECTIONS:
        nodes = sections[section_name]
        if len(nodes) != 1:
            failures.append(
                f"{xml_path}: must declare exactly one <{section_name}> section (found {len(nodes)})"
            )
            continue
        failures.extend(_audit_data_extraction_section(xml_path, section_name, nodes[0]))

    return failures


def check_data_extraction_rules(
    manifest: XmlNode,
    apk_path: Path,
    zf: zipfile.ZipFile,
    runner: AaptRunner,
) -> CheckResult:
    apps = manifest.find_children("application")
    if len(apps) != 1:
        msg = "Missing <application> element" if not apps else f"Expected exactly 1 <application> (found {len(apps)})"
        return CheckResult(name="data_extraction_rules", passed=False, details=[msg])
    app = apps[0]

    rules_attrs = [attr for attr in app.attrs if _is_android_attr(attr, "dataExtractionRules")]
    if len(rules_attrs) != 1:
        msg = (
            "android:dataExtractionRules is omitted (must reference an XML rules resource)"
            if not rules_attrs
            else f"Expected exactly 1 android:dataExtractionRules attribute (found {len(rules_attrs)})"
        )
        return CheckResult(name="data_extraction_rules", passed=False, details=[msg])

    rules_attr = rules_attrs[0]
    ref = parse_xml_ref(rules_attr.raw_value)
    if ref is None:
        return CheckResult(
            name="data_extraction_rules",
            passed=False,
            details=[
                f"android:dataExtractionRules must be a resource reference (got {rules_attr.raw_value!r})"
            ],
        )

    res_table = runner.dump_resources(apk_path)
    xml_paths = res_table.resolve_paths(ref)
    if not xml_paths:
        return CheckResult(
            name="data_extraction_rules",
            passed=False,
            details=[
                f"android:dataExtractionRules ({rules_attr.raw_value}) did not resolve to any APK XML resource"
            ],
        )

    apk_entries = set(zf.namelist())
    failures: list[str] = []
    verified: list[str] = []
    for xml_path in xml_paths:
        if xml_path not in apk_entries:
            failures.append(f"Resolved dataExtractionRules XML missing from APK: {xml_path}")
            continue
        roots = runner.dump_xmltree(apk_path, xml_path)
        xml_failures = _audit_data_extraction_rules_xml(xml_path, roots)
        if xml_failures:
            failures.extend(xml_failures)
        else:
            verified.append(
                f"android:dataExtractionRules={rules_attr.raw_value} -> {xml_path} "
                f"(cloud-backup and device-transfer exclude all {len(REQUIRED_DATA_EXTRACTION_EXCLUDES)} required domains)"
            )

    if failures:
        return CheckResult(name="data_extraction_rules", passed=False, details=failures)
    return CheckResult(name="data_extraction_rules", passed=True, details=verified)


def check_no_cleartext(
    manifest: XmlNode,
    apk_path: Path,
    zf: zipfile.ZipFile,
    runner: AaptRunner,
) -> CheckResult:
    app = _find_application(manifest)
    if app is None:
        return CheckResult(name="no_cleartext_traffic", passed=False, details=["Missing <application> element"])

    failures: list[str] = []
    cleartext_attr = app.get_attr("usesCleartextTraffic")
    if cleartext_attr is None:
        failures.append("android:usesCleartextTraffic is omitted (must be explicitly false)")
    else:
        cleartext_val = parse_xml_bool(cleartext_attr.raw_value)
        if cleartext_val is not False:
            failures.append(
                f"android:usesCleartextTraffic must be false (got {cleartext_attr.raw_value!r})"
            )

    # Also audit android:networkSecurityConfig if present so it cannot re-enable cleartext.
    nsc_checked: list[str] = []
    nsc_attr = app.get_attr("networkSecurityConfig")
    if nsc_attr is not None:
        ref = parse_xml_ref(nsc_attr.raw_value)
        if ref is None:
            failures.append(
                f"android:networkSecurityConfig has unresolvable value {nsc_attr.raw_value!r}"
            )
        else:
            res_table = runner.dump_resources(apk_path)
            paths = res_table.resolve_paths(ref)
            if not paths:
                failures.append(
                    f"android:networkSecurityConfig ({nsc_attr.raw_value}) did not resolve to any APK XML"
                )
            for xml_path in paths:
                if xml_path not in zf.namelist():
                    failures.append(f"Resolved networkSecurityConfig missing from APK: {xml_path}")
                    continue
                nsc_checked.append(xml_path)
                roots = runner.dump_xmltree(apk_path, xml_path)
                for root in roots:
                    for elem in [root, *root.iter_descendants()]:
                        perm_attr = elem.get_attr("cleartextTrafficPermitted", android_only=False)
                        if perm_attr is not None:
                            perm_val = parse_xml_bool(perm_attr.raw_value)
                            if perm_val is not False:
                                failures.append(
                                    f"{xml_path} <{elem.tag}> sets cleartextTrafficPermitted={perm_attr.raw_value!r}"
                                )

    if failures:
        return CheckResult(name="no_cleartext_traffic", passed=False, details=failures)
    details = ["android:usesCleartextTraffic=false"]
    if nsc_checked:
        details.append(f"networkSecurityConfig audited: {', '.join(nsc_checked)}")
    return CheckResult(name="no_cleartext_traffic", passed=True, details=details)


def _is_accessibility_service(service: XmlNode) -> bool:
    perm_attr = service.get_attr("permission")
    if perm_attr and parse_xml_str(perm_attr.raw_value) == BIND_ACCESSIBILITY_SERVICE_PERMISSION:
        return True
    for filt in service.find_children("intent-filter"):
        for act in filt.find_children("action"):
            name_attr = act.get_attr("name")
            if name_attr and parse_xml_str(name_attr.raw_value) == ACCESSIBILITY_SERVICE_ACTION:
                return True
    for meta in service.find_children("meta-data"):
        name_attr = meta.get_attr("name")
        if name_attr and parse_xml_str(name_attr.raw_value) == ACCESSIBILITY_META_DATA_NAME:
            return True
    return False


def _audit_accessibility_xml(xml_path: str, roots: list[XmlNode]) -> list[str]:
    failures: list[str] = []
    acc_roots = [node for node in roots if node.tag == "accessibility-service"]
    if not acc_roots:
        return [f"{xml_path}: missing <accessibility-service> root element"]

    for acc in acc_roots:
        # 1. accessibilityFlags must equal FLAG_INPUT_METHOD_EDITOR (0x8000) ONLY
        flags_attr = acc.get_attr("accessibilityFlags")
        if flags_attr is None:
            failures.append(
                f"{xml_path}: android:accessibilityFlags is missing (must be FLAG_INPUT_METHOD_EDITOR=0x8000 only)"
            )
        else:
            flags_val = parse_xml_int(flags_attr.raw_value)
            if flags_val is None:
                failures.append(
                    f"{xml_path}: android:accessibilityFlags is not an integer literal ({flags_attr.raw_value!r})"
                )
            else:
                u32 = flags_val & 0xFFFFFFFF
                if u32 != FLAG_INPUT_METHOD_EDITOR:
                    decoded = decode_accessibility_flags(u32)
                    extra = u32 & ~FLAG_INPUT_METHOD_EDITOR
                    missing_ime = (u32 & FLAG_INPUT_METHOD_EDITOR) == 0
                    parts: list[str] = []
                    if missing_ime:
                        parts.append("missing FLAG_INPUT_METHOD_EDITOR(0x8000)")
                    if extra:
                        parts.append(f"disallowed flags: {', '.join(decode_accessibility_flags(extra))}")
                    failures.append(
                        f"{xml_path}: android:accessibilityFlags=0x{u32:x} [{', '.join(decoded) or 'none'}] "
                        f"({'; '.join(parts)})"
                    )

        # 2. No event listening (accessibilityEventTypes must be absent or 0)
        events_attr = acc.get_attr("accessibilityEventTypes")
        if events_attr is not None:
            events_val = parse_xml_int(events_attr.raw_value)
            if events_val is None:
                failures.append(
                    f"{xml_path}: android:accessibilityEventTypes is not an integer literal ({events_attr.raw_value!r})"
                )
            elif (events_val & 0xFFFFFFFF) != 0:
                failures.append(
                    f"{xml_path}: android:accessibilityEventTypes=0x{events_val & 0xFFFFFFFF:x} "
                    f"(must be omitted or 0; no event listening allowed)"
                )

        # 3. No window retrieval / keylogging / screenshot / gesture / other can* capabilities
        checked_caps: set[str] = set()
        for cap_name in FORBIDDEN_ACCESSIBILITY_CAPABILITIES:
            checked_caps.add(cap_name)
            cap_attr = acc.get_attr(cap_name)
            if cap_attr is None:
                continue
            cap_val = parse_xml_bool(cap_attr.raw_value)
            if cap_val is not False:
                failures.append(
                    f"{xml_path}: android:{cap_name}={cap_attr.raw_value!r} is forbidden (must be false or omitted)"
                )

        # Catch any other future/unknown can* boolean capability set to true or non-false
        for attr in acc.attrs:
            if attr.name in checked_caps or not attr.name.startswith("can"):
                continue
            if attr.namespace not in ("", "android", ANDROID_NS):
                continue
            cap_val = parse_xml_bool(attr.raw_value)
            if cap_val is not False:
                failures.append(
                    f"{xml_path}: android:{attr.name}={attr.raw_value!r} is forbidden (must be false or omitted)"
                )

    return failures


def check_accessibility_service(
    manifest: XmlNode,
    apk_path: Path,
    zf: zipfile.ZipFile,
    runner: AaptRunner,
) -> CheckResult:
    app = _find_application(manifest)
    if app is None:
        return CheckResult(name="accessibility_service", passed=False, details=["Missing <application> element"])

    services = [s for s in app.find_children("service") if _is_accessibility_service(s)]
    if not services:
        return CheckResult(
            name="accessibility_service",
            passed=False,
            details=["No AccessibilityService declaration found in AndroidManifest.xml"],
        )

    failures: list[str] = []
    verified_notes: list[str] = []
    apk_entries = set(zf.namelist())
    res_table: ResourceTable | None = None

    for svc in services:
        svc_name_attr = svc.get_attr("name")
        svc_name = (parse_xml_str(svc_name_attr.raw_value) if svc_name_attr else None) or "<unnamed service>"

        # Must be protected by BIND_ACCESSIBILITY_SERVICE
        perm_attr = svc.get_attr("permission")
        perm_val = parse_xml_str(perm_attr.raw_value) if perm_attr else None
        if perm_val != BIND_ACCESSIBILITY_SERVICE_PERMISSION:
            failures.append(
                f"Service {svc_name}: android:permission={perm_val!r} "
                f"(must be {BIND_ACCESSIBILITY_SERVICE_PERMISSION!r})"
            )

        # Must declare AccessibilityService intent-filter action
        has_action = any(
            parse_xml_str(act.get_attr("name").raw_value) == ACCESSIBILITY_SERVICE_ACTION
            for filt in svc.find_children("intent-filter")
            for act in filt.find_children("action")
            if act.get_attr("name") is not None
        )
        if not has_action:
            failures.append(
                f"Service {svc_name}: missing <intent-filter> action {ACCESSIBILITY_SERVICE_ACTION}"
            )

        # Must bind an accessibilityservice metadata XML resource
        meta_nodes = [
            m
            for m in svc.find_children("meta-data")
            if m.get_attr("name") is not None
            and parse_xml_str(m.get_attr("name").raw_value) == ACCESSIBILITY_META_DATA_NAME
        ]
        if not meta_nodes:
            failures.append(f"Service {svc_name}: missing <meta-data android:name=\"{ACCESSIBILITY_META_DATA_NAME}\">")
            continue

        for meta in meta_nodes:
            res_attr = meta.get_attr("resource")
            if res_attr is None:
                failures.append(f"Service {svc_name}: accessibility <meta-data> missing android:resource")
                continue

            xml_paths: list[str] = []
            direct_str = parse_xml_str(res_attr.raw_value)
            if direct_str:
                xml_paths = [direct_str]
            else:
                ref = parse_xml_ref(res_attr.raw_value)
                if ref is None:
                    failures.append(
                        f"Service {svc_name}: unparseable android:resource={res_attr.raw_value!r}"
                    )
                    continue
                if res_table is None:
                    res_table = runner.dump_resources(apk_path)
                xml_paths = res_table.resolve_paths(ref)

            if not xml_paths:
                failures.append(
                    f"Service {svc_name}: android:resource={res_attr.raw_value} could not be resolved in resources.arsc"
                )
                continue

            for xml_path in xml_paths:
                if xml_path not in apk_entries:
                    failures.append(f"Service {svc_name}: resolved config {xml_path} not present in APK")
                    continue
                roots = runner.dump_xmltree(apk_path, xml_path)
                xml_failures = _audit_accessibility_xml(xml_path, roots)
                if xml_failures:
                    failures.extend(f"Service {svc_name}: {msg}" for msg in xml_failures)
                else:
                    verified_notes.append(
                        f"{svc_name} -> {xml_path} (BIND_ACCESSIBILITY_SERVICE, FLAG_INPUT_METHOD_EDITOR only, "
                        f"no events/capabilities)"
                    )

    if failures:
        return CheckResult(name="accessibility_service", passed=False, details=failures)
    return CheckResult(name="accessibility_service", passed=True, details=verified_notes)


def _zip_entry_data_offset(apk_path: Path, info: zipfile.ZipInfo) -> int:
    """Compute the exact byte offset of a ZIP entry's payload from its Local File Header."""
    with apk_path.open("rb") as fh:
        fh.seek(info.header_offset)
        lfh = fh.read(30)
        if len(lfh) != 30 or lfh[:4] != b"PK\x03\x04":
            raise ToolError(
                f"Invalid ZIP local file header at offset {info.header_offset} for {info.filename}"
            )
        fname_len, extra_len = struct.unpack("<HH", lfh[26:30])
        return info.header_offset + 30 + fname_len + extra_len


def check_native_library(apk_path: Path, zf: zipfile.ZipFile) -> CheckResult:
    try:
        info = zf.getinfo(NATIVE_LIB_ENTRY)
    except KeyError:
        native_entries = [n for n in zf.namelist() if n.startswith("lib/")]
        return CheckResult(
            name="native_arm64_library",
            passed=False,
            details=[
                f"Missing {NATIVE_LIB_ENTRY} in APK",
                f"Present lib/ entries: {', '.join(native_entries) or '(none)'}",
            ],
        )

    failures: list[str] = []

    libraries = [n for n in zf.namelist() if n.startswith("lib/") and not n.endswith("/")]
    if libraries != [NATIVE_LIB_ENTRY]:
        failures.append("Expected exactly one Walkie native library and no other lib/ entries")

    if info.compress_type != zipfile.ZIP_STORED:
        failures.append(
            f"{NATIVE_LIB_ENTRY} must be stored uncompressed (ZIP_STORED) for direct mmap; "
            f"got compress_type={info.compress_type}"
        )

    data_offset = _zip_entry_data_offset(apk_path, info)
    if data_offset % PAGE_ALIGNMENT != 0:
        failures.append(
            f"{NATIVE_LIB_ENTRY} payload offset 0x{data_offset:x} ({data_offset}) "
            f"is not {PAGE_ALIGNMENT}-byte page-aligned (remainder {data_offset % PAGE_ALIGNMENT})"
        )

    if info.file_size < 64:
        failures.append(f"{NATIVE_LIB_ENTRY} is too small to be a valid ELF64 library ({info.file_size} bytes)")
    else:
        with zf.open(info, "r") as fh:
            hdr = fh.read(64)
        if len(hdr) < 64 or hdr[:4] != b"\x7fELF":
            failures.append(f"{NATIVE_LIB_ENTRY} does not have an ELF magic header")
        else:
            ei_class = hdr[4]
            ei_data = hdr[5]
            e_type, e_machine = struct.unpack("<HH", hdr[16:20])
            if ei_class != ELF_CLASS_64 or ei_data != ELF_DATA_LSB:
                failures.append(
                    f"{NATIVE_LIB_ENTRY} is not 64-bit little-endian ELF (class={ei_class}, data={ei_data})"
                )
            if e_type != ELF_TYPE_DYN:
                failures.append(f"{NATIVE_LIB_ENTRY} is not an ELF shared object (e_type={e_type}, expected 3)")
            if e_machine != ELF_MACHINE_AARCH64:
                failures.append(
                    f"{NATIVE_LIB_ENTRY} is not AArch64/arm64-v8a (e_machine={e_machine}, expected {ELF_MACHINE_AARCH64})"
                )

    if failures:
        return CheckResult(name="native_arm64_library", passed=False, details=failures)

    align_note = "16 KiB" if data_offset % 16384 == 0 else "4 KiB"
    return CheckResult(
        name="native_arm64_library",
        passed=True,
        details=[
            f"{NATIVE_LIB_ENTRY}: valid ELF64 AArch64 shared lib, {info.file_size} bytes, "
            f"ZIP_STORED, {align_note}-aligned (offset 0x{data_offset:x})"
        ],
    )


def _hash_bounded_model_entry(
    zf: zipfile.ZipFile,
    info: zipfile.ZipInfo,
    expected_bytes: int,
    *,
    is_gzip: bool,
) -> tuple[int, str] | str:
    """Stream-hash a model ZIP entry (unpacked or .gz) with 64 KiB chunks and strict size caps."""
    if is_gzip:
        max_raw_bytes = expected_bytes + MODEL_READ_CHUNK_BYTES
        if info.file_size == 0:
            return f"{info.filename} is empty (not a valid gzip stream)"
        if info.file_size > max_raw_bytes:
            return (
                f"{info.filename} compressed size ({info.file_size} bytes) exceeds "
                f"safe limit ({max_raw_bytes} bytes)"
            )
    elif info.file_size != expected_bytes:
        return (
            f"{info.filename} size mismatch in ZIP header: "
            f"expected {expected_bytes} bytes, got {info.file_size}"
        )

    h = hashlib.sha256()
    total_bytes = 0
    try:
        with ExitStack() as stack:
            raw_fh = stack.enter_context(zf.open(info, "r"))
            stream = (
                stack.enter_context(gzip.GzipFile(fileobj=raw_fh, mode="rb"))
                if is_gzip
                else raw_fh
            )
            while True:
                remaining = expected_bytes - total_bytes
                to_read = min(MODEL_READ_CHUNK_BYTES, remaining + 1)
                chunk = stream.read(to_read)
                if not chunk:
                    break
                total_bytes += len(chunk)
                if total_bytes > expected_bytes:
                    kind = "decompressed payload exceeds expected size" if is_gzip else "exceeds expected size"
                    action = "decompression" if is_gzip else "read"
                    return (
                        f"{info.filename} {kind} "
                        f"({expected_bytes} bytes); aborted {action}"
                    )
                h.update(chunk)
    except (zipfile.BadZipFile, gzip.BadGzipFile, zlib.error, EOFError, OSError) as exc:
        kind = "gzip/ZIP decompression" if is_gzip else "ZIP/integrity read"
        return f"{info.filename} failed {kind}: {exc}"

    if total_bytes != expected_bytes:
        kind = "decompressed size mismatch" if is_gzip else "size mismatch"
        return (
            f"{info.filename} {kind}: "
            f"expected {expected_bytes} bytes, got {total_bytes}"
        )
    return total_bytes, h.hexdigest()


def check_model_asset(zf: zipfile.ZipFile, spec: ModelAssetSpec) -> CheckResult:
    unpacked_infos = [info for info in zf.infolist() if info.filename == spec.unpacked_entry]
    gz_infos = [info for info in zf.infolist() if info.filename == spec.gz_entry]

    if not unpacked_infos and not gz_infos:
        present = sorted(n for n in zf.namelist() if n.startswith(MODELS_PREFIX))
        return CheckResult(
            name=spec.check_name,
            passed=False,
            details=[
                f"Missing {spec.label} under {MODELS_PREFIX} "
                f"(expected {spec.unpacked_entry} or {spec.gz_entry})",
                f"Present under {MODELS_PREFIX}: {', '.join(present) or '(none)'}",
            ],
        )

    failures: list[str] = []
    verified: list[str] = []

    if len(unpacked_infos) > 1:
        failures.append(f"Duplicate ZIP entries found for {spec.unpacked_entry} ({len(unpacked_infos)})")
    elif unpacked_infos:
        info = unpacked_infos[0]
        outcome = _hash_bounded_model_entry(zf, info, spec.expected_bytes, is_gzip=False)
        if isinstance(outcome, str):
            failures.append(outcome)
        else:
            size, actual = outcome
            if actual.lower() != spec.expected_sha256:
                failures.append(
                    f"{spec.unpacked_entry} SHA-256 mismatch: "
                    f"expected {spec.expected_sha256}, got {actual}"
                )
            else:
                verified.append(
                    f"{spec.unpacked_entry} ({size} bytes) matches pinned size and SHA-256"
                )

    if len(gz_infos) > 1:
        failures.append(f"Duplicate ZIP entries found for {spec.gz_entry} ({len(gz_infos)})")
    elif gz_infos:
        info = gz_infos[0]
        outcome = _hash_bounded_model_entry(zf, info, spec.expected_bytes, is_gzip=True)
        if isinstance(outcome, str):
            failures.append(outcome)
        else:
            size, actual = outcome
            if actual.lower() != spec.expected_sha256:
                failures.append(
                    f"{spec.gz_entry} decompressed SHA-256 mismatch: "
                    f"expected {spec.expected_sha256}, got {actual}"
                )
            else:
                verified.append(
                    f"{spec.gz_entry} ({info.file_size} bytes gz -> {size} bytes) "
                    f"matches pinned decompressed size and SHA-256"
                )

    if failures:
        return CheckResult(name=spec.check_name, passed=False, details=failures)
    return CheckResult(name=spec.check_name, passed=True, details=verified)


def check_persian_model(zf: zipfile.ZipFile) -> CheckResult:
    return check_model_asset(zf, PERSIAN_MODEL_SPEC)


def check_vad_model(zf: zipfile.ZipFile) -> CheckResult:
    return check_model_asset(zf, VAD_MODEL_SPEC)


def check_clipboard_only(manifest: XmlNode, zf: zipfile.ZipFile) -> CheckResult:
    """Reject the optional Android service and its platform API in non-accessibility builds."""
    failures = []
    for node in manifest.iter_descendants():
        for attr in node.attrs:
            if any(value in attr.raw_value for value in (
                    BIND_ACCESSIBILITY_SERVICE_PERMISSION, ACCESSIBILITY_SERVICE_ACTION,
                    ACCESSIBILITY_META_DATA_NAME)):
                failures.append(f"Accessibility declaration on {node.tag}")
    for entry in zf.namelist():
        if entry.endswith(".dex") and b"Landroid/accessibilityservice/" in zf.read(entry):
            failures.append(f"Accessibility service API present in {entry}")
    return CheckResult("clipboard_only_no_accessibility_service", not failures, failures)


def _parse_dex_symbols(
    data: bytes,
) -> tuple[set[str], set[tuple[str, str]], set[str]] | None:
    """Parse type descriptors, method references, and strings from a binary DEX payload.

    Returns ``None`` for lightweight synthetic stub payloads that do not carry a full DEX header.
    """
    if len(data) < 112 or data[:4] != b"dex\n" or data[7:8] != b"\x00":
        return None

    all_types: set[str] = set()
    all_methods: set[tuple[str, str]] = set()
    all_strings: set[str] = set()
    offset = 0

    while offset < len(data):
        if len(data) - offset < 112:
            return None
        if data[offset : offset + 4] != b"dex\n" or data[offset + 7 : offset + 8] != b"\x00":
            return None
        file_size, header_size, endian_tag = struct.unpack_from("<III", data, offset + 32)
        if header_size not in (0x70, 0x78) or endian_tag != 0x12345678:
            return None
        if file_size < header_size or offset + file_size > len(data):
            return None

        str_size, str_off, typ_size, typ_off = struct.unpack_from("<4I", data, offset + 56)
        mth_size, mth_off = struct.unpack_from("<2I", data, offset + 88)

        section_end = offset + file_size
        if str_size and (str_off < header_size or offset + str_off + str_size * 4 > section_end):
            return None
        if typ_size and (typ_off < header_size or offset + typ_off + typ_size * 4 > section_end):
            return None
        if mth_size and (mth_off < header_size or offset + mth_off + mth_size * 8 > section_end):
            return None

        strings: list[str] = []
        for idx in range(str_size):
            (str_data_off,) = struct.unpack_from("<I", data, offset + str_off + idx * 4)
            pos = offset + str_data_off
            if str_data_off < header_size or pos >= section_end:
                return None
            # Skip ULEB128 utf16_size (up to 5 bytes).
            uleb_len = 0
            while pos < section_end and (data[pos] & 0x80) and uleb_len < 5:
                pos += 1
                uleb_len += 1
            if pos >= section_end or uleb_len >= 5:
                return None
            pos += 1
            nul = data.find(b"\x00", pos, section_end)
            if nul == -1:
                return None
            decoded = data[pos:nul].decode("utf-8", errors="replace")
            strings.append(decoded)
            all_strings.add(decoded)

        types: list[str] = []
        for idx in range(typ_size):
            (desc_idx,) = struct.unpack_from("<I", data, offset + typ_off + idx * 4)
            if desc_idx >= len(strings):
                return None
            desc = strings[desc_idx]
            types.append(desc)
            all_types.add(desc)

        for idx in range(mth_size):
            class_idx, _proto_idx, name_idx = struct.unpack_from(
                "<HHI", data, offset + mth_off + idx * 8
            )
            if class_idx >= len(types) or name_idx >= len(strings):
                return None
            all_methods.add((types[class_idx], strings[name_idx]))

        offset += file_size

    return all_types, all_methods, all_strings


def check_surrounding_text_isolation(zf: zipfile.ZipFile, flavor: str) -> CheckResult:
    """Forbid getSurroundingText in non-assisted flavors; allow it optionally in assisted."""
    if flavor not in VALID_FLAVORS:
        return CheckResult(
            "surrounding_text_isolation",
            False,
            [f"Unsupported flavor: {flavor!r}"],
        )

    dex_entries = [entry for entry in zf.namelist() if entry.endswith(".dex")]
    if not dex_entries:
        return CheckResult(
            "surrounding_text_isolation",
            False,
            ["No .dex entries found in APK"],
        )

    if flavor == "assisted":
        saw_method = False
        for entry in dex_entries:
            data = zf.read(entry)
            parsed = _parse_dex_symbols(data)
            if parsed is not None:
                _types, methods, strings = parsed
                if any(name == SURROUNDING_TEXT_METHOD for _cls, name in methods) or (
                    SURROUNDING_TEXT_METHOD in strings
                ):
                    saw_method = True
            elif SURROUNDING_TEXT_METHOD.encode("ascii") in data:
                saw_method = True
        status = (
            "optional getSurroundingText present in assisted flavor"
            if saw_method
            else "optional getSurroundingText absent in assisted flavor"
        )
        return CheckResult("surrounding_text_isolation", True, [status])

    failures: list[str] = []
    for entry in dex_entries:
        data = zf.read(entry)
        parsed = _parse_dex_symbols(data)
        if parsed is not None:
            types, methods, strings = parsed
            for cls, name in sorted(methods):
                if name == SURROUNDING_TEXT_METHOD:
                    failures.append(
                        f"Forbidden {SURROUNDING_TEXT_METHOD} method in {flavor} flavor: "
                        f"{entry}: {cls}->{name}"
                    )
            if SURROUNDING_TEXT_TYPE in types:
                failures.append(
                    f"Forbidden SurroundingText API in {flavor} flavor: "
                    f"{entry}: {SURROUNDING_TEXT_TYPE}"
                )
            if SURROUNDING_TEXT_METHOD in strings and not any(
                name == SURROUNDING_TEXT_METHOD for _cls, name in methods
            ):
                failures.append(
                    f"Forbidden {SURROUNDING_TEXT_METHOD} reference in {flavor} flavor: {entry}"
                )
        else:
            if SURROUNDING_TEXT_METHOD.encode("ascii") in data:
                failures.append(
                    f"Forbidden {SURROUNDING_TEXT_METHOD} method in {flavor} flavor: {entry}"
                )
            if SURROUNDING_TEXT_TYPE.encode("ascii") in data:
                failures.append(
                    f"Forbidden SurroundingText API in {flavor} flavor: {entry}"
                )

    if failures:
        return CheckResult("surrounding_text_isolation", False, failures)
    return CheckResult(
        "surrounding_text_isolation",
        True,
        [f"No getSurroundingText method or SurroundingText API in {flavor} DEX"],
    )


def check_no_window_or_clipboard_reads(zf: zipfile.ZipFile) -> CheckResult:
    """Reject accessibility window reads, clipboard reads, and broad IME reads in all flavors."""
    dex_entries = [entry for entry in zf.namelist() if entry.endswith(".dex")]
    if not dex_entries:
        return CheckResult(
            "no_window_or_clipboard_reads",
            False,
            ["No .dex entries found in APK"],
        )

    failures: list[str] = []
    for entry in dex_entries:
        data = zf.read(entry)
        parsed = _parse_dex_symbols(data)
        if parsed is not None:
            types, methods, strings = parsed
            for forbidden_type in sorted(FORBIDDEN_READ_TYPES & types):
                failures.append(f"Forbidden read API type in {entry}: {forbidden_type}")
            matched_method_names: set[str] = set()
            for cls, name in sorted(methods):
                if name in FORBIDDEN_READ_METHODS:
                    matched_method_names.add(name)
                    failures.append(f"Forbidden read method in {entry}: {cls}->{name}")
                elif cls == "Landroid/content/ClipboardManager;" and name in FORBIDDEN_CLIPBOARD_METHODS:
                    failures.append(f"Forbidden clipboard read method in {entry}: {cls}->{name}")
                elif name == "findFocus" and (
                    cls.startswith("Landroid/accessibilityservice/")
                    or cls == "Lapp/walkie/android/DirectInputService;"
                ):
                    failures.append(
                        f"Forbidden accessibility focus read method in {entry}: {cls}->{name}"
                    )
                elif name == "getSource" and cls in FORBIDDEN_ACCESSIBILITY_EVENT_TYPES:
                    failures.append(
                        f"Forbidden accessibility event source read in {entry}: {cls}->{name}"
                    )
                elif name == "getSelectedText" and cls.startswith("Landroid/view/inputmethod/"):
                    failures.append(
                        f"Forbidden InputConnection read method in {entry}: {cls}->{name}"
                    )
            for token in sorted((FORBIDDEN_READ_METHODS - matched_method_names) & strings):
                failures.append(f"Forbidden read API reference in {entry}: {token}")
        else:
            for forbidden_type in sorted(FORBIDDEN_READ_TYPES):
                if forbidden_type.encode("ascii") in data:
                    failures.append(f"Forbidden read API type in {entry}: {forbidden_type}")
            for token in sorted(FORBIDDEN_READ_METHODS):
                if token.encode("ascii") in data:
                    failures.append(f"Forbidden read method in {entry}: {token}")

    if failures:
        return CheckResult("no_window_or_clipboard_reads", False, failures)
    return CheckResult(
        "no_window_or_clipboard_reads",
        True,
        [f"No window, clipboard, or broad IME text-read APIs across {len(dex_entries)} DEX file(s)"],
    )


def verify_apk(apk_path: Path, *, aapt_path: str | None = None, flavor: str = "full") -> tuple[list[CheckResult], str]:
    if flavor not in VALID_FLAVORS:
        raise ToolError(f"Unsupported flavor: {flavor!r}")
    if not apk_path.is_file():
        raise ToolError(f"APK file not found: {apk_path}")
    if not zipfile.is_zipfile(apk_path):
        raise ToolError(f"File is not a valid ZIP/APK archive: {apk_path}")

    binary, is_aapt2 = find_aapt(aapt_path)
    runner = AaptRunner(binary, is_aapt2)

    manifest_roots = runner.dump_xmltree(apk_path, "AndroidManifest.xml")
    manifest = _find_manifest_root(manifest_roots)
    aapt_pkg, aapt_perms = runner.dump_permissions(apk_path)

    with zipfile.ZipFile(apk_path, "r") as zf:
        results: list[CheckResult] = []
        results.extend(
            check_permissions(manifest, aapt_pkg, aapt_perms, flavor in INTERNET_FLAVORS)
        )
        results.append(check_api_level(manifest))
        results.append(check_component_exposure(manifest, flavor))
        results.append(check_backup_disabled(manifest))
        results.append(check_data_extraction_rules(manifest, apk_path, zf, runner))
        results.append(check_no_cleartext(manifest, apk_path, zf, runner))
        if flavor in NON_ACCESSIBILITY_FLAVORS:
            results.append(check_clipboard_only(manifest, zf))
        else:
            results.append(check_accessibility_service(manifest, apk_path, zf, runner))
        results.append(check_surrounding_text_isolation(zf, flavor))
        results.append(check_no_window_or_clipboard_reads(zf))
        results.append(check_native_library(apk_path, zf))
        results.append(check_persian_model(zf))
        results.append(check_vad_model(zf))

    return results, f"{binary} ({'aapt2' if is_aapt2 else 'aapt'})"


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Verify Walkie Android APK privacy, manifest, accessibility, native lib, and model invariants."
    )
    parser.add_argument("apk", help="Path to the built/merged APK file to inspect.")
    parser.add_argument(
        "--aapt",
        default=None,
        help="Optional explicit path to Android SDK aapt or aapt2 binary.",
    )
    parser.add_argument(
        "--json",
        action="store_true",
        dest="as_json",
        help="Emit machine-readable JSON output.",
    )
    parser.add_argument(
        "--flavor",
        choices=("full", "clipboard", "connected", "assisted"),
        default="full",
    )
    args = parser.parse_args(argv)

    apk_path = Path(args.apk).expanduser()
    try:
        results, tool_info = verify_apk(apk_path, aapt_path=args.aapt, flavor=args.flavor)
    except ToolError as exc:
        if args.as_json:
            print(json.dumps({"ok": False, "error": str(exc)}, indent=2))
        else:
            print(f"ERROR: {exc}", file=sys.stderr)
        return 2

    passed_count = sum(1 for r in results if r.passed)
    failed_count = len(results) - passed_count

    if args.as_json:
        payload = {
            "ok": failed_count == 0,
            "apk": str(apk_path),
            "tool": tool_info,
            "passed": passed_count,
            "failed": failed_count,
            "checks": [
                {"name": r.name, "passed": r.passed, "details": r.details}
                for r in results
            ],
        }
        print(json.dumps(payload, indent=2))
    else:
        print(f"Walkie Android Privacy Check: {apk_path}")
        print(f"Inspector: {tool_info}")
        print()
        for res in results:
            status = "PASS" if res.passed else "FAIL"
            print(f"[{status}] {res.name}")
            for line in res.details:
                print(f"       {line}")
        print()
        if failed_count == 0:
            print(f"PASS: {passed_count}/{len(results)} privacy checks passed.")
        else:
            print(f"FAIL: {failed_count}/{len(results)} privacy checks failed.")

    return 0 if failed_count == 0 else 1


if __name__ == "__main__":
    raise SystemExit(main())
