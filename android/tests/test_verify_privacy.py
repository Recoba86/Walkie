#!/usr/bin/env python3
"""Focused unit tests for android/tests/verify_privacy.py and flavor packaging scripts."""

from __future__ import annotations

import contextlib
import io
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import unittest
from unittest import mock
import zipfile

sys.path.insert(0, str(Path(__file__).resolve().parent))
import verify_privacy as vp


ANDROID_DIR = Path(__file__).resolve().parent.parent
BUILD_APK_SCRIPT = ANDROID_DIR / "scripts" / "build-apk.sh"
SIGN_PREVIEW_SCRIPT = ANDROID_DIR / "scripts" / "sign-preview.sh"


def _encode_uleb128(value: int) -> bytes:
    out = bytearray()
    while True:
        byte = value & 0x7F
        value >>= 7
        if value:
            out.append(byte | 0x80)
        else:
            out.append(byte)
            return bytes(out)


def _build_minimal_dex(
    *,
    types: tuple[str, ...] = (),
    methods: tuple[tuple[str, str], ...] = (),
    extra_strings: tuple[str, ...] = (),
) -> bytes:
    """Build a minimal valid binary DEX (version 039) with string/type/method tables."""
    type_list = sorted(set(types) | {cls for cls, _name in methods})
    string_list = sorted(set(type_list) | {name for _cls, name in methods} | set(extra_strings))
    str_idx = {s: i for i, s in enumerate(string_list)}
    type_idx = {t: i for i, t in enumerate(type_list)}
    method_list = sorted(set(methods))

    header_size = 0x70
    str_ids_off = header_size if string_list else 0
    typ_ids_off = header_size + len(string_list) * 4 if type_list else 0
    mth_ids_off = header_size + len(string_list) * 4 + len(type_list) * 4 if method_list else 0
    data_off = header_size + len(string_list) * 4 + len(type_list) * 4 + len(method_list) * 8

    str_data_chunks = bytearray()
    str_offsets: list[int] = []
    for text in string_list:
        str_offsets.append(data_off + len(str_data_chunks))
        raw = text.encode("utf-8")
        str_data_chunks.extend(_encode_uleb128(len(text)))
        str_data_chunks.extend(raw)
        str_data_chunks.append(0)

    file_size = data_off + len(str_data_chunks)

    header = bytearray(header_size)
    header[0:8] = b"dex\n039\x00"
    struct.pack_into(
        "<18I",
        header,
        32,
        file_size,
        header_size,
        0x12345678,
        0,
        0,
        0,
        len(string_list),
        str_ids_off,
        len(type_list),
        typ_ids_off,
        0,
        0,
        0,
        0,
        len(method_list),
        mth_ids_off,
        0,
        0,
    )

    body = bytearray()
    for off in str_offsets:
        body.extend(struct.pack("<I", off))
    for desc in type_list:
        body.extend(struct.pack("<I", str_idx[desc]))
    for cls, name in method_list:
        body.extend(struct.pack("<HHI", type_idx[cls], 0, str_idx[name]))
    body.extend(str_data_chunks)
    return bytes(header) + bytes(body)


def _build_aapt_manifest(
    *,
    permissions: tuple[str, ...] = (
        "android.permission.RECORD_AUDIO",
        "android.permission.SYSTEM_ALERT_WINDOW",
        "android.permission.FOREGROUND_SERVICE",
        "android.permission.FOREGROUND_SERVICE_MICROPHONE",
        "android.permission.POST_NOTIFICATIONS",
    ),
    extra_manifest_xml: str = "",
    data_extraction_rules_attr: str | None = "      A: android:dataExtractionRules(0x0101063e)=@0x7f060000",
    app_children_xml: str = "",
) -> str:
    perm_lines = "\n".join(
        f'    E: uses-permission (line=10)\n'
        f'      A: android:name(0x01010003)="{perm}" (Raw: "{perm}")'
        for perm in permissions
    )
    parts = [
        "N: android=http://schemas.android.com/apk/res/android",
        "  E: manifest (line=2)",
        '    A: package="app.walkie.android" (Raw: "app.walkie.android")',
        "    E: uses-sdk (line=7)",
        "      A: android:minSdkVersion(0x0101020c)=(type 0x10)0x21",
        "      A: android:targetSdkVersion(0x01010270)=(type 0x10)0x24",
        perm_lines,
    ]
    if extra_manifest_xml:
        parts.append(extra_manifest_xml.rstrip("\n"))
    parts.extend(
        [
            "    E: application (line=18)",
            "      A: android:allowBackup(0x01010280)=(type 0x12)0x0",
            "      A: android:fullBackupContent(0x010104eb)=(type 0x12)0x0",
            "      A: android:usesCleartextTraffic(0x010104ec)=(type 0x12)0x0",
        ]
    )
    if data_extraction_rules_attr:
        parts.append(data_extraction_rules_attr.rstrip("\n"))
    if app_children_xml:
        parts.append(app_children_xml.rstrip("\n"))
    return "\n".join(part for part in parts if part) + "\n"


MAIN_ACTIVITY_AAPT = """\
      E: activity (line=28)
        A: android:name(0x01010003)="app.walkie.android.MainActivity" (Raw: "app.walkie.android.MainActivity")
        A: android:exported(0x01010010)=(type 0x12)0xffffffff
        A: android:launchMode(0x0101001d)=(type 0x10)0x1
        E: intent-filter (line=32)
          E: action (line=33)
            A: android:name(0x01010003)="android.intent.action.MAIN" (Raw: "android.intent.action.MAIN")
          E: category (line=35)
            A: android:name(0x01010003)="android.intent.category.LAUNCHER" (Raw: "android.intent.category.LAUNCHER")"""

DICTATION_SERVICE_AAPT = """\
      E: service (line=39)
        A: android:name(0x01010003)="app.walkie.android.DictationService" (Raw: "app.walkie.android.DictationService")
        A: android:exported(0x01010010)=(type 0x12)0x0
        A: android:foregroundServiceType(0x01010599)=(type 0x11)0x80"""

DIRECT_INPUT_SERVICE_AAPT = """\
      E: service (line=43)
        A: android:name(0x01010003)="app.walkie.android.DirectInputService" (Raw: "app.walkie.android.DirectInputService")
        A: android:permission(0x01010006)="android.permission.BIND_ACCESSIBILITY_SERVICE" (Raw: "android.permission.BIND_ACCESSIBILITY_SERVICE")
        A: android:exported(0x01010010)=(type 0x12)0xffffffff
        E: intent-filter (line=47)
          E: action (line=48)
            A: android:name(0x01010003)="android.accessibilityservice.AccessibilityService" (Raw: "android.accessibilityservice.AccessibilityService")
        E: meta-data (line=51)
          A: android:name(0x01010003)="android.accessibilityservice" (Raw: "android.accessibilityservice")
          A: android:resource(0x01010025)=@0x7f060001"""

TEXT_EDITOR_ACTIVITY_AAPT = """\
      E: activity (line=44)
        A: android:label(0x01010001)=@0x7f040001
        A: android:name(0x01010003)="app.walkie.android.TextEditorActivity" (Raw: "app.walkie.android.TextEditorActivity")
        A: android:exported(0x01010010)=(type 0x12)0x0
        A: android:excludeFromRecents(0x01010017)=(type 0x12)0xffffffff"""

LEGACY_PROCESS_TEXT_EDITOR_ACTIVITY_AAPT = """\
      E: activity (line=44)
        A: android:label(0x01010001)=@0x7f040001
        A: android:name(0x01010003)="app.walkie.android.TextEditorActivity" (Raw: "app.walkie.android.TextEditorActivity")
        A: android:exported(0x01010010)=(type 0x12)0xffffffff
        A: android:excludeFromRecents(0x01010017)=(type 0x12)0xffffffff
        E: intent-filter (line=49)
          A: android:label(0x01010001)=@0x7f040002
          E: action (line=50)
            A: android:name(0x01010003)="android.intent.action.PROCESS_TEXT" (Raw: "android.intent.action.PROCESS_TEXT")
          E: category (line=52)
            A: android:name(0x01010003)="android.intent.category.DEFAULT" (Raw: "android.intent.category.DEFAULT")
          E: data (line=54)
            A: android:mimeType(0x01010026)="text/plain" (Raw: "text/plain")"""

CONNECTED_MANIFEST_AAPT2 = """\
N: android=http://schemas.android.com/apk/res/android (line=2)
  E: manifest (line=2)
    A: package="app.walkie.android" (Raw: "app.walkie.android")
      E: uses-sdk (line=7)
        A: http://schemas.android.com/apk/res/android:minSdkVersion(0x0101020c)=33
        A: http://schemas.android.com/apk/res/android:targetSdkVersion(0x01010270)=36
      E: uses-permission (line=11)
        A: http://schemas.android.com/apk/res/android:name(0x01010003)="android.permission.INTERNET" (Raw: "android.permission.INTERNET")
      E: application (line=18)
        A: http://schemas.android.com/apk/res/android:allowBackup(0x01010280)=false
        A: http://schemas.android.com/apk/res/android:usesCleartextTraffic(0x010104ec)=false
        A: http://schemas.android.com/apk/res/android:dataExtractionRules(0x0101063e)=@0x7f060000
          E: activity (line=28)
            A: http://schemas.android.com/apk/res/android:name(0x01010003)="app.walkie.android.MainActivity" (Raw: "app.walkie.android.MainActivity")
            A: http://schemas.android.com/apk/res/android:exported(0x01010010)=true
              E: intent-filter (line=32)
                  E: action (line=33)
                    A: http://schemas.android.com/apk/res/android:name(0x01010003)="android.intent.action.MAIN" (Raw: "android.intent.action.MAIN")
                  E: category (line=35)
                    A: http://schemas.android.com/apk/res/android:name(0x01010003)="android.intent.category.LAUNCHER" (Raw: "android.intent.category.LAUNCHER")
          E: activity (line=39)
            A: http://schemas.android.com/apk/res/android:name(0x01010003)="app.walkie.android.TextEditorActivity" (Raw: "app.walkie.android.TextEditorActivity")
            A: http://schemas.android.com/apk/res/android:exported(0x01010010)=false
          E: service (line=50)
            A: http://schemas.android.com/apk/res/android:name(0x01010003)="app.walkie.android.DictationService" (Raw: "app.walkie.android.DictationService")
            A: http://schemas.android.com/apk/res/android:exported(0x01010010)=false
"""

ASSISTED_MANIFEST_AAPT2 = (
    CONNECTED_MANIFEST_AAPT2
    + """\
          E: service (line=55)
            A: http://schemas.android.com/apk/res/android:name(0x01010003)="app.walkie.android.DirectInputService" (Raw: "app.walkie.android.DirectInputService")
            A: http://schemas.android.com/apk/res/android:permission(0x01010006)="android.permission.BIND_ACCESSIBILITY_SERVICE" (Raw: "android.permission.BIND_ACCESSIBILITY_SERVICE")
            A: http://schemas.android.com/apk/res/android:exported(0x01010010)=true
              E: intent-filter (line=58)
                  E: action (line=59)
                    A: http://schemas.android.com/apk/res/android:name(0x01010003)="android.accessibilityservice.AccessibilityService" (Raw: "android.accessibilityservice.AccessibilityService")
              E: meta-data (line=61)
                A: http://schemas.android.com/apk/res/android:name(0x01010003)="android.accessibilityservice" (Raw: "android.accessibilityservice")
                A: http://schemas.android.com/apk/res/android:resource(0x01010025)=@0x7f060001
"""
)


ALL_EXCLUDED_DOMAINS: tuple[str, ...] = (
    "root",
    "file",
    "database",
    "sharedpref",
    "external",
    "device_root",
    "device_file",
    "device_database",
    "device_sharedpref",
)

DIRECT_INPUT_SERVICE_XML_AAPT = """\
N: android=http://schemas.android.com/apk/res/android
  E: accessibility-service (line=12)
    A: android:accessibilityFlags(0x01010384)=(type 0x11)0x8000
    A: android:canRetrieveWindowContent(0x01010385)=(type 0x12)0x0
"""

DEFAULT_AAPT_RESOURCES = """\
      config (default):
        resource 0x7f060000 app.walkie.android:xml/data_extraction_rules: t=0x03 d=0x00000000 (s=0x0008 r=0x00)
          (string8) "res/4j.xml"
        resource 0x7f060001 app.walkie.android:xml/direct_input_service: t=0x03 d=0x0000000b (s=0x0008 r=0x00)
          (string8) "res/qg.xml"
"""

DEFAULT_AAPT2_RESOURCES = """\
    resource 0x7f060000 xml/data_extraction_rules
      () (file) res/custom_rules.xml type=XML
    resource 0x7f060001 xml/direct_input_service
      () (file) res/qg.xml type=XML
"""

OFFLINE_PERMS: set[str] = {
    "android.permission.RECORD_AUDIO",
    "android.permission.SYSTEM_ALERT_WINDOW",
    "android.permission.FOREGROUND_SERVICE",
    "android.permission.FOREGROUND_SERVICE_MICROPHONE",
    "android.permission.POST_NOTIFICATIONS",
}
ONLINE_PERMS: set[str] = OFFLINE_PERMS | {"android.permission.INTERNET"}


def _build_data_extraction_rules_xml(
    *,
    cloud_domains: tuple[str, ...] = ALL_EXCLUDED_DOMAINS,
    device_domains: tuple[str, ...] = ALL_EXCLUDED_DOMAINS,
    include_cloud: bool = True,
    include_device: bool = True,
    cloud_extra_attrs: tuple[str, ...] = (),
    device_extra_attrs: tuple[str, ...] = (),
    cloud_extra_children: str = "",
    device_extra_children: str = "",
    indent_step: int = 2,
) -> str:
    s1 = " " * indent_step
    s2 = " " * (indent_step * 2)
    s3 = " " * (indent_step * 2 + 2)
    lines = ["E: data-extraction-rules (line=3)"]

    def _append_section(
        tag: str,
        domains: tuple[str, ...],
        extra_attrs: tuple[str, ...],
        extra_children: str,
    ) -> None:
        lines.append(f"{s1}E: {tag} (line=4)")
        for attr in extra_attrs:
            lines.append(f"{s2}A: {attr}")
        for domain in domains:
            lines.append(f"{s2}E: exclude (line=5)")
            lines.append(f'{s3}A: domain="{domain}" (Raw: "{domain}")')
            lines.append(f'{s3}A: path="." (Raw: ".")')
        if extra_children:
            lines.append(extra_children.rstrip("\n"))

    if include_cloud:
        _append_section("cloud-backup", cloud_domains, cloud_extra_attrs, cloud_extra_children)
    if include_device:
        _append_section("device-transfer", device_domains, device_extra_attrs, device_extra_children)
    return "\n".join(lines) + "\n"


def _parse_manifest(xmltree_text: str) -> vp.XmlNode:
    roots = vp.parse_xmltree(xmltree_text)
    return vp._find_manifest_root(roots)


class ComponentExposureContractTest(unittest.TestCase):
    def test_valid_flavors_pass_aapt(self) -> None:
        cases = {
            "clipboard": "\n".join((MAIN_ACTIVITY_AAPT, DICTATION_SERVICE_AAPT)),
            "full": "\n".join((MAIN_ACTIVITY_AAPT, DICTATION_SERVICE_AAPT, DIRECT_INPUT_SERVICE_AAPT)),
            "connected": "\n".join((MAIN_ACTIVITY_AAPT, DICTATION_SERVICE_AAPT, TEXT_EDITOR_ACTIVITY_AAPT)),
            "assisted": "\n".join(
                (
                    MAIN_ACTIVITY_AAPT,
                    DICTATION_SERVICE_AAPT,
                    DIRECT_INPUT_SERVICE_AAPT,
                    TEXT_EDITOR_ACTIVITY_AAPT,
                )
            ),
        }
        for flavor, children in cases.items():
            with self.subTest(flavor=flavor):
                manifest = _parse_manifest(_build_aapt_manifest(app_children_xml=children))
                res = vp.check_component_exposure(manifest, flavor)
                self.assertTrue(res.passed, msg=f"{flavor} failed unexpectedly: {res.details}")

    def test_valid_connected_and_assisted_pass_aapt2(self) -> None:
        for flavor, manifest_text in (
            ("connected", CONNECTED_MANIFEST_AAPT2),
            ("assisted", ASSISTED_MANIFEST_AAPT2),
        ):
            with self.subTest(flavor=flavor):
                manifest = _parse_manifest(manifest_text)
                res = vp.check_component_exposure(manifest, flavor)
                self.assertTrue(res.passed, msg=f"aapt2 {flavor} failed: {res.details}")

    def test_connected_and_assisted_reject_missing_text_editor_activity(self) -> None:
        cases = {
            "connected": (MAIN_ACTIVITY_AAPT, DICTATION_SERVICE_AAPT),
            "assisted": (MAIN_ACTIVITY_AAPT, DICTATION_SERVICE_AAPT, DIRECT_INPUT_SERVICE_AAPT),
        }
        for flavor, components in cases.items():
            with self.subTest(flavor=flavor):
                manifest = _parse_manifest(
                    _build_aapt_manifest(app_children_xml="\n".join(components))
                )
                res = vp.check_component_exposure(manifest, flavor)
                self.assertFalse(res.passed)
                self.assertTrue(
                    any("TextEditorActivity" in line for line in res.details),
                    msg=res.details,
                )

    def test_assisted_rejects_missing_direct_input_service(self) -> None:
        manifest = _parse_manifest(
            _build_aapt_manifest(
                app_children_xml="\n".join(
                    (MAIN_ACTIVITY_AAPT, DICTATION_SERVICE_AAPT, TEXT_EDITOR_ACTIVITY_AAPT)
                )
            )
        )
        res = vp.check_component_exposure(manifest, "assisted")
        self.assertFalse(res.passed)
        self.assertTrue(
            any("DirectInputService" in line for line in res.details),
            msg=res.details,
        )

    def test_connected_and_assisted_reject_exported_or_missing_exported_text_editor(self) -> None:
        bases = {
            "connected": (MAIN_ACTIVITY_AAPT, DICTATION_SERVICE_AAPT),
            "assisted": (MAIN_ACTIVITY_AAPT, DICTATION_SERVICE_AAPT, DIRECT_INPUT_SERVICE_AAPT),
        }
        for flavor, base in bases.items():
            for replacement in (
                'A: android:exported(0x01010010)=(type 0x12)0xffffffff',
                "",
            ):
                with self.subTest(flavor=flavor, replacement=replacement):
                    bad_activity = TEXT_EDITOR_ACTIVITY_AAPT.replace(
                        '        A: android:exported(0x01010010)=(type 0x12)0x0',
                        f"        {replacement}" if replacement else "",
                    )
                    manifest = _parse_manifest(
                        _build_aapt_manifest(app_children_xml="\n".join((*base, bad_activity)))
                    )
                    res = vp.check_component_exposure(manifest, flavor)
                    self.assertFalse(res.passed)

    def test_connected_and_assisted_reject_any_intent_filter_on_text_editor(self) -> None:
        bases = {
            "connected": (MAIN_ACTIVITY_AAPT, DICTATION_SERVICE_AAPT),
            "assisted": (MAIN_ACTIVITY_AAPT, DICTATION_SERVICE_AAPT, DIRECT_INPUT_SERVICE_AAPT),
        }
        mutations: dict[str, str] = {
            "legacy_exported_process_text": LEGACY_PROCESS_TEXT_EDITOR_ACTIVITY_AAPT,
            "unexported_process_text_filter": TEXT_EDITOR_ACTIVITY_AAPT
            + """
        E: intent-filter (line=49)
          E: action (line=50)
            A: android:name(0x01010003)="android.intent.action.PROCESS_TEXT" (Raw: "android.intent.action.PROCESS_TEXT")
          E: category (line=52)
            A: android:name(0x01010003)="android.intent.category.DEFAULT" (Raw: "android.intent.category.DEFAULT")
          E: data (line=54)
            A: android:mimeType(0x01010026)="text/plain" (Raw: "text/plain")""",
            "unexported_send_filter": TEXT_EDITOR_ACTIVITY_AAPT
            + """
        E: intent-filter (line=49)
          E: action (line=50)
            A: android:name(0x01010003)="android.intent.action.SEND" (Raw: "android.intent.action.SEND")
          E: category (line=52)
            A: android:name(0x01010003)="android.intent.category.DEFAULT" (Raw: "android.intent.category.DEFAULT")""",
            "empty_intent_filter": TEXT_EDITOR_ACTIVITY_AAPT
            + """
        E: intent-filter (line=49)""",
        }

        for flavor, base in bases.items():
            for name, bad_activity in mutations.items():
                with self.subTest(flavor=flavor, mutation=name):
                    manifest = _parse_manifest(
                        _build_aapt_manifest(app_children_xml="\n".join((*base, bad_activity)))
                    )
                    res = vp.check_component_exposure(manifest, flavor)
                    self.assertFalse(
                        res.passed,
                        msg=f"{flavor}/{name} unexpectedly passed: {res.details}",
                    )

    def test_all_flavors_forbid_action_process_text(self) -> None:
        flavor_bases = {
            "clipboard": (DICTATION_SERVICE_AAPT,),
            "full": (DICTATION_SERVICE_AAPT, DIRECT_INPUT_SERVICE_AAPT),
            "connected": (DICTATION_SERVICE_AAPT, TEXT_EDITOR_ACTIVITY_AAPT),
            "assisted": (DICTATION_SERVICE_AAPT, DIRECT_INPUT_SERVICE_AAPT, TEXT_EDITOR_ACTIVITY_AAPT),
        }

        # 1. PROCESS_TEXT filter attached to MainActivity
        main_with_process_text = (
            MAIN_ACTIVITY_AAPT
            + """
        E: intent-filter (line=38)
          E: action (line=39)
            A: android:name(0x01010003)="android.intent.action.PROCESS_TEXT" (Raw: "android.intent.action.PROCESS_TEXT")
          E: category (line=40)
            A: android:name(0x01010003)="android.intent.category.DEFAULT" (Raw: "android.intent.category.DEFAULT")
          E: data (line=41)
            A: android:mimeType(0x01010026)="text/plain" (Raw: "text/plain")"""
        )
        for flavor, rest in flavor_bases.items():
            with self.subTest(case="process_text_on_main", flavor=flavor):
                manifest = _parse_manifest(
                    _build_aapt_manifest(app_children_xml="\n".join((main_with_process_text, *rest)))
                )
                res = vp.check_component_exposure(manifest, flavor)
                self.assertFalse(res.passed)
                self.assertTrue(
                    any("ACTION_PROCESS_TEXT" in line for line in res.details),
                    msg=res.details,
                )

        # 2. PROCESS_TEXT inside <queries>
        queries_xml = """\
    E: queries (line=16)
      E: intent (line=17)
        E: action (line=18)
          A: android:name(0x01010003)="android.intent.action.PROCESS_TEXT" (Raw: "android.intent.action.PROCESS_TEXT")"""
        for flavor, rest in flavor_bases.items():
            with self.subTest(case="process_text_in_queries", flavor=flavor):
                manifest = _parse_manifest(
                    _build_aapt_manifest(
                        extra_manifest_xml=queries_xml,
                        app_children_xml="\n".join((MAIN_ACTIVITY_AAPT, *rest)),
                    )
                )
                res = vp.check_component_exposure(manifest, flavor)
                self.assertFalse(res.passed)
                self.assertTrue(
                    any("ACTION_PROCESS_TEXT" in line for line in res.details),
                    msg=res.details,
                )

    def test_clipboard_and_full_reject_text_editor_activity(self) -> None:
        for flavor, base in (
            ("clipboard", (MAIN_ACTIVITY_AAPT, DICTATION_SERVICE_AAPT)),
            ("full", (MAIN_ACTIVITY_AAPT, DICTATION_SERVICE_AAPT, DIRECT_INPUT_SERVICE_AAPT)),
        ):
            for variant_name, editor_xml in (
                ("unexported_editor", TEXT_EDITOR_ACTIVITY_AAPT),
                ("legacy_exported_editor", LEGACY_PROCESS_TEXT_EDITOR_ACTIVITY_AAPT),
            ):
                with self.subTest(flavor=flavor, variant=variant_name):
                    manifest = _parse_manifest(
                        _build_aapt_manifest(
                            app_children_xml="\n".join((*base, editor_xml))
                        )
                    )
                    res = vp.check_component_exposure(manifest, flavor)
                    self.assertFalse(res.passed)

    def test_unexpected_and_duplicate_components_rejected(self) -> None:
        extras = {
            "activity_alias": """\
      E: activity-alias (line=60)
        A: android:name(0x01010003)="app.walkie.android.TextEditorAlias" (Raw: "app.walkie.android.TextEditorAlias")
        A: android:exported(0x01010010)=(type 0x12)0xffffffff""",
            "receiver": """\
      E: receiver (line=60)
        A: android:name(0x01010003)="app.walkie.android.BootReceiver" (Raw: "app.walkie.android.BootReceiver")
        A: android:exported(0x01010010)=(type 0x12)0x0""",
            "provider": """\
      E: provider (line=60)
        A: android:name(0x01010003)="app.walkie.android.ExtraProvider" (Raw: "app.walkie.android.ExtraProvider")
        A: android:exported(0x01010010)=(type 0x12)0x0""",
            "duplicate_text_editor": TEXT_EDITOR_ACTIVITY_AAPT,
        }
        bases = {
            "connected": (MAIN_ACTIVITY_AAPT, DICTATION_SERVICE_AAPT, TEXT_EDITOR_ACTIVITY_AAPT),
            "assisted": (
                MAIN_ACTIVITY_AAPT,
                DICTATION_SERVICE_AAPT,
                DIRECT_INPUT_SERVICE_AAPT,
                TEXT_EDITOR_ACTIVITY_AAPT,
            ),
        }
        for flavor, base in bases.items():
            for name, extra in extras.items():
                with self.subTest(flavor=flavor, extra=name):
                    manifest = _parse_manifest(
                        _build_aapt_manifest(app_children_xml="\n".join((*base, extra)))
                    )
                    res = vp.check_component_exposure(manifest, flavor)
                    self.assertFalse(res.passed, msg=f"{flavor} extra {name!r} unexpectedly passed")

        # DirectInputService forbidden in connected; duplicate DirectInputService forbidden in assisted
        for flavor, base in bases.items():
            with self.subTest(flavor=flavor, extra="direct_input_service"):
                manifest = _parse_manifest(
                    _build_aapt_manifest(
                        app_children_xml="\n".join((*base, DIRECT_INPUT_SERVICE_AAPT))
                    )
                )
                self.assertFalse(vp.check_component_exposure(manifest, flavor).passed)

    def test_existing_components_intent_filters_enforced(self) -> None:
        # DictationService must not declare any intent-filter
        dictation_with_filter = (
            DICTATION_SERVICE_AAPT
            + """
        E: intent-filter (line=41)
          E: action (line=42)
            A: android:name(0x01010003)="app.walkie.android.ACTION_DICTATE" (Raw: "app.walkie.android.ACTION_DICTATE")"""
        )
        manifest = _parse_manifest(
            _build_aapt_manifest(
                app_children_xml="\n".join((MAIN_ACTIVITY_AAPT, dictation_with_filter))
            )
        )
        self.assertFalse(vp.check_component_exposure(manifest, "clipboard").passed)

        # DirectInputService in full and assisted must not gain <data> or extra action
        direct_with_data = DIRECT_INPUT_SERVICE_AAPT.replace(
            '            A: android:name(0x01010003)="android.accessibilityservice.AccessibilityService" (Raw: "android.accessibilityservice.AccessibilityService")',
            '            A: android:name(0x01010003)="android.accessibilityservice.AccessibilityService" (Raw: "android.accessibilityservice.AccessibilityService")\n'
            '          E: data (line=49)\n'
            '            A: android:mimeType(0x01010026)="text/plain" (Raw: "text/plain")',
        )
        for flavor, extra in (("full", ()), ("assisted", (TEXT_EDITOR_ACTIVITY_AAPT,))):
            with self.subTest(flavor=flavor):
                manifest_acc = _parse_manifest(
                    _build_aapt_manifest(
                        app_children_xml="\n".join(
                            (MAIN_ACTIVITY_AAPT, DICTATION_SERVICE_AAPT, direct_with_data, *extra)
                        )
                    )
                )
                self.assertFalse(vp.check_component_exposure(manifest_acc, flavor).passed)

    def test_permissions_contract_retained(self) -> None:
        online_manifest = _parse_manifest(
            _build_aapt_manifest(
                permissions=tuple(sorted(ONLINE_PERMS)),
                app_children_xml="\n".join(
                    (MAIN_ACTIVITY_AAPT, DICTATION_SERVICE_AAPT, TEXT_EDITOR_ACTIVITY_AAPT)
                ),
            )
        )
        results_conn = vp.check_permissions(online_manifest, "app.walkie.android", set(), connected=True)
        self.assertTrue(all(r.passed for r in results_conn), msg=results_conn)

        results_offline = vp.check_permissions(online_manifest, "app.walkie.android", set(), connected=False)
        self.assertFalse(all(r.passed for r in results_offline))

        extra_perm_manifest = _parse_manifest(
            _build_aapt_manifest(
                permissions=tuple(sorted(ONLINE_PERMS | {"android.permission.ACCESS_NETWORK_STATE"})),
                app_children_xml="\n".join(
                    (MAIN_ACTIVITY_AAPT, DICTATION_SERVICE_AAPT, TEXT_EDITOR_ACTIVITY_AAPT)
                ),
            )
        )
        results_extra = vp.check_permissions(
            extra_perm_manifest, "app.walkie.android", set(), connected=True
        )
        self.assertFalse(all(r.passed for r in results_extra))


class DataExtractionRulesContractTest(unittest.TestCase):
    def _run_check(
        self,
        manifest_text: str,
        *,
        resources_text: str = DEFAULT_AAPT_RESOURCES,
        xml_trees: dict[str, str] | None = None,
        apk_entries: tuple[str, ...] | None = None,
    ) -> vp.CheckResult:
        manifest = _parse_manifest(manifest_text)
        res_table = vp.parse_resources_output(resources_text)
        trees = (
            {"res/4j.xml": _build_data_extraction_rules_xml()}
            if xml_trees is None
            else xml_trees
        )
        entries = tuple(trees.keys()) if apk_entries is None else apk_entries

        with tempfile.TemporaryDirectory(prefix="walkie-data-rules-") as tmpdir:
            apk_path = Path(tmpdir) / "synthetic.apk"
            with zipfile.ZipFile(apk_path, "w") as zf:
                for entry in entries:
                    zf.writestr(entry, b"binary-xml-stub")

            runner = vp.AaptRunner(Path("/fake/aapt"), False)
            with (
                zipfile.ZipFile(apk_path, "r") as zf,
                mock.patch.object(runner, "dump_resources", return_value=res_table),
                mock.patch.object(
                    runner,
                    "dump_xmltree",
                    side_effect=lambda _apk, xml_path: vp.parse_xmltree(trees[xml_path]),
                ),
            ):
                return vp.check_data_extraction_rules(manifest, apk_path, zf, runner)

    def test_valid_aapt_and_aapt2_resolution_pass(self) -> None:
        aapt_res = self._run_check(
            _build_aapt_manifest(app_children_xml="\n".join((MAIN_ACTIVITY_AAPT, DICTATION_SERVICE_AAPT)))
        )
        self.assertTrue(aapt_res.passed, msg=aapt_res.details)
        self.assertTrue(any("res/4j.xml" in line for line in aapt_res.details), msg=aapt_res.details)

        aapt2_res = self._run_check(
            CONNECTED_MANIFEST_AAPT2,
            resources_text=DEFAULT_AAPT2_RESOURCES,
            xml_trees={"res/custom_rules.xml": _build_data_extraction_rules_xml(indent_step=4)},
        )
        self.assertTrue(aapt2_res.passed, msg=aapt2_res.details)
        self.assertTrue(
            any("res/custom_rules.xml" in line for line in aapt2_res.details),
            msg=aapt2_res.details,
        )

    def test_valid_resource_alias_and_encryption_flag_pass(self) -> None:
        alias_resources = """\
      config (default):
        resource 0x7f060000 app.walkie.android:xml/data_extraction_rules: t=0x01 d=0x7f060009 (s=0x0008 r=0x00)
          (reference) 0x7f060009
        resource 0x7f060009 app.walkie.android:xml/rules_real: t=0x03 d=0x00000000 (s=0x0008 r=0x00)
          (string8) "res/zz.xml"
"""
        res = self._run_check(
            _build_aapt_manifest(app_children_xml=MAIN_ACTIVITY_AAPT),
            resources_text=alias_resources,
            xml_trees={
                "res/zz.xml": _build_data_extraction_rules_xml(
                    cloud_extra_attrs=("disableIfNoEncryptionCapabilities=(type 0x12)0xffffffff",)
                )
            },
        )
        self.assertTrue(res.passed, msg=res.details)

    def test_manifest_and_resource_resolution_failures(self) -> None:
        cases = {
            "missing_attr": (
                _build_aapt_manifest(data_extraction_rules_attr=None),
                DEFAULT_AAPT_RESOURCES,
                {"res/4j.xml": _build_data_extraction_rules_xml()},
                ("res/4j.xml",),
            ),
            "boolean_instead_of_ref": (
                _build_aapt_manifest(
                    data_extraction_rules_attr="      A: android:dataExtractionRules(0x0101063e)=(type 0x12)0x0"
                ),
                DEFAULT_AAPT_RESOURCES,
                {"res/4j.xml": _build_data_extraction_rules_xml()},
                ("res/4j.xml",),
            ),
            "literal_path_string_rejected": (
                _build_aapt_manifest(
                    data_extraction_rules_attr='      A: android:dataExtractionRules(0x0101063e)="res/4j.xml" (Raw: "res/4j.xml")'
                ),
                DEFAULT_AAPT_RESOURCES,
                {"res/4j.xml": _build_data_extraction_rules_xml()},
                ("res/4j.xml",),
            ),
            "unresolved_resource_id": (
                _build_aapt_manifest(
                    data_extraction_rules_attr="      A: android:dataExtractionRules(0x0101063e)=@0x7f069999"
                ),
                DEFAULT_AAPT_RESOURCES,
                {"res/4j.xml": _build_data_extraction_rules_xml()},
                ("res/4j.xml",),
            ),
            "missing_apk_entry": (
                _build_aapt_manifest(),
                DEFAULT_AAPT_RESOURCES,
                {"res/4j.xml": _build_data_extraction_rules_xml()},
                (),
            ),
            "weak_qualifier_config_rejected": (
                _build_aapt_manifest(),
                DEFAULT_AAPT_RESOURCES
                + """\
      config (v31):
        resource 0x7f060000 app.walkie.android:xml/data_extraction_rules: t=0x03 d=0x00000000 (s=0x0008 r=0x00)
          (string8) "res/4k.xml"
""",
                {
                    "res/4j.xml": _build_data_extraction_rules_xml(),
                    "res/4k.xml": _build_data_extraction_rules_xml(include_device=False),
                },
                ("res/4j.xml", "res/4k.xml"),
            ),
        }
        for name, (manifest_text, resources_text, xml_trees, apk_entries) in cases.items():
            with self.subTest(case=name):
                res = self._run_check(
                    manifest_text,
                    resources_text=resources_text,
                    xml_trees=xml_trees,
                    apk_entries=apk_entries,
                )
                self.assertFalse(res.passed, msg=f"Case {name!r} unexpectedly passed: {res.details}")

    def test_xml_structure_and_section_mutations_rejected(self) -> None:
        valid_manifest = _build_aapt_manifest()
        mutations: dict[str, str] = {
            "wrong_root": "E: full-backup-content (line=1)\n",
            "missing_cloud_backup": _build_data_extraction_rules_xml(include_cloud=False),
            "missing_device_transfer": _build_data_extraction_rules_xml(include_device=False),
            "duplicate_cloud_backup": _build_data_extraction_rules_xml()
            + '  E: cloud-backup (line=30)\n    E: exclude (line=31)\n      A: domain="root" (Raw: "root")\n      A: path="." (Raw: ".")\n',
            "cloud_include_added": _build_data_extraction_rules_xml(
                cloud_extra_children=(
                    '    E: include (line=20)\n'
                    '      A: domain="sharedpref" (Raw: "sharedpref")\n'
                    '      A: path="." (Raw: ".")'
                )
            ),
            "device_include_added": _build_data_extraction_rules_xml(
                device_extra_children=(
                    '    E: include (line=20)\n'
                    '      A: domain="file" (Raw: "file")\n'
                    '      A: path="." (Raw: ".")'
                )
            ),
            "encryption_flag_false": _build_data_extraction_rules_xml(
                cloud_extra_attrs=("disableIfNoEncryptionCapabilities=(type 0x12)0x0",)
            ),
            "encryption_flag_without_excludes": _build_data_extraction_rules_xml(
                cloud_domains=(),
                cloud_extra_attrs=("disableIfNoEncryptionCapabilities=(type 0x12)0xffffffff",),
            ),
            "unexpected_device_transfer_attr": _build_data_extraction_rules_xml(
                device_extra_attrs=("disableIfNoEncryptionCapabilities=(type 0x12)0xffffffff",)
            ),
            "partial_path": _build_data_extraction_rules_xml().replace(
                'A: path="." (Raw: ".")', 'A: path="prefs.xml" (Raw: "prefs.xml")', 1
            ),
            "empty_path": _build_data_extraction_rules_xml().replace(
                'A: path="." (Raw: ".")', 'A: path="" (Raw: "")', 1
            ),
            "namespaced_domain_attr": _build_data_extraction_rules_xml().replace(
                'A: domain="root" (Raw: "root")',
                'A: android:domain="root" (Raw: "root")',
                1,
            ),
            "unexpected_exclude_attr": _build_data_extraction_rules_xml().replace(
                '      A: path="." (Raw: ".")',
                '      A: path="." (Raw: ".")\n      A: requireFlags="clientSideEncryption" (Raw: "clientSideEncryption")',
                1,
            ),
            "duplicate_domain_exclude": _build_data_extraction_rules_xml(
                cloud_domains=ALL_EXCLUDED_DOMAINS + ("root",)
            ),
            "non_literal_domain_ref": _build_data_extraction_rules_xml().replace(
                'A: domain="root" (Raw: "root")',
                "A: domain=@0x7f040001",
                1,
            ),
            "unexpected_section_child": _build_data_extraction_rules_xml(
                device_extra_children="    E: other (line=25)"
            ),
        }
        for name, bad_xml in mutations.items():
            with self.subTest(mutation=name):
                res = self._run_check(valid_manifest, xml_trees={"res/4j.xml": bad_xml})
                self.assertFalse(res.passed, msg=f"Mutation {name!r} unexpectedly passed: {res.details}")

    def test_every_required_domain_enforced_in_both_sections(self) -> None:
        valid_manifest = _build_aapt_manifest()
        for domain in ALL_EXCLUDED_DOMAINS:
            remaining = tuple(d for d in ALL_EXCLUDED_DOMAINS if d != domain)
            with self.subTest(section="cloud-backup", missing=domain):
                res = self._run_check(
                    valid_manifest,
                    xml_trees={"res/4j.xml": _build_data_extraction_rules_xml(cloud_domains=remaining)},
                )
                self.assertFalse(res.passed)
                self.assertTrue(any(domain in line for line in res.details), msg=res.details)
            with self.subTest(section="device-transfer", missing=domain):
                res = self._run_check(
                    valid_manifest,
                    xml_trees={"res/4j.xml": _build_data_extraction_rules_xml(device_domains=remaining)},
                )
                self.assertFalse(res.passed)
                self.assertTrue(any(domain in line for line in res.details), msg=res.details)


class DexReadIsolationContractTest(unittest.TestCase):
    def _open_apk_with_dex(self, entries: dict[str, bytes]) -> tuple[tempfile.TemporaryDirectory[str], zipfile.ZipFile]:
        tmpdir = tempfile.TemporaryDirectory(prefix="walkie-dex-isolation-")
        apk_path = Path(tmpdir.name) / "synthetic.apk"
        with zipfile.ZipFile(apk_path, "w") as zf:
            for name, payload in entries.items():
                zf.writestr(name, payload)
        return tmpdir, zipfile.ZipFile(apk_path, "r")

    def test_minimal_dex_builder_parses_cleanly(self) -> None:
        dex = _build_minimal_dex(
            types=("Landroid/view/inputmethod/SurroundingText;",),
            methods=(
                (
                    "Landroid/accessibilityservice/InputMethod$AccessibilityInputConnection;",
                    "getSurroundingText",
                ),
            ),
        )
        parsed = vp._parse_dex_symbols(dex)
        self.assertIsNotNone(parsed)
        assert parsed is not None
        types, methods, strings = parsed
        self.assertIn("Landroid/view/inputmethod/SurroundingText;", types)
        self.assertIn(
            (
                "Landroid/accessibilityservice/InputMethod$AccessibilityInputConnection;",
                "getSurroundingText",
            ),
            methods,
        )
        self.assertIn("getSurroundingText", strings)

    def test_surrounding_text_allowed_only_in_assisted(self) -> None:
        assisted_dex = _build_minimal_dex(
            types=("Landroid/view/inputmethod/SurroundingText;",),
            methods=(
                (
                    "Landroid/accessibilityservice/InputMethod$AccessibilityInputConnection;",
                    "commitText",
                ),
                (
                    "Landroid/accessibilityservice/InputMethod$AccessibilityInputConnection;",
                    "getSurroundingText",
                ),
                ("Landroid/view/inputmethod/SurroundingText;", "getText"),
                ("Landroid/view/inputmethod/SurroundingText;", "getSelectionStart"),
                ("Landroid/view/inputmethod/SurroundingText;", "getSelectionEnd"),
                ("Lapp/walkie/android/DirectInputService;", "getSelectedText"),
                ("Landroid/content/ClipboardManager;", "setPrimaryClip"),
                ("Landroid/widget/EditText;", "getText"),
                ("Landroid/view/View;", "findFocus"),
            ),
        )
        tmpdir, zf = self._open_apk_with_dex({"classes.dex": assisted_dex})
        try:
            self.assertTrue(vp.check_surrounding_text_isolation(zf, "assisted").passed)
            self.assertTrue(vp.check_no_window_or_clipboard_reads(zf).passed)
            for non_assisted in ("full", "clipboard", "connected"):
                with self.subTest(flavor=non_assisted):
                    res = vp.check_surrounding_text_isolation(zf, non_assisted)
                    self.assertFalse(res.passed, msg=f"{non_assisted} unexpectedly allowed getSurroundingText")
                    self.assertTrue(
                        any("getSurroundingText" in line for line in res.details),
                        msg=res.details,
                    )
        finally:
            zf.close()
            tmpdir.cleanup()

    def test_surrounding_text_is_optional_in_assisted(self) -> None:
        clean_dex = _build_minimal_dex(
            methods=(
                (
                    "Landroid/accessibilityservice/InputMethod$AccessibilityInputConnection;",
                    "commitText",
                ),
            )
        )
        tmpdir, zf = self._open_apk_with_dex({"classes.dex": clean_dex})
        try:
            for flavor in ("full", "clipboard", "connected", "assisted"):
                with self.subTest(flavor=flavor):
                    self.assertTrue(vp.check_surrounding_text_isolation(zf, flavor).passed)
        finally:
            zf.close()
            tmpdir.cleanup()

    def test_non_assisted_rejects_surrounding_text_variants_and_multidex(self) -> None:
        cases = {
            "reflection_string": {
                "classes.dex": _build_minimal_dex(extra_strings=("getSurroundingText",)),
            },
            "type_only": {
                "classes.dex": _build_minimal_dex(
                    types=("Landroid/view/inputmethod/SurroundingText;",)
                ),
            },
            "walkie_method_name": {
                "classes.dex": _build_minimal_dex(
                    methods=(("Lapp/walkie/android/DirectInputService;", "getSurroundingText"),)
                ),
            },
            "secondary_dex": {
                "classes.dex": _build_minimal_dex(),
                "classes2.dex": _build_minimal_dex(
                    methods=(
                        (
                            "Landroid/accessibilityservice/InputMethod$AccessibilityInputConnection;",
                            "getSurroundingText",
                        ),
                    )
                ),
            },
            "raw_stub_dex": {
                "classes.dex": b"dex\n039\x00getSurroundingText",
            },
        }
        for name, dex_entries in cases.items():
            tmpdir, zf = self._open_apk_with_dex(dex_entries)
            try:
                for flavor in ("full", "clipboard", "connected"):
                    with self.subTest(case=name, flavor=flavor):
                        res = vp.check_surrounding_text_isolation(zf, flavor)
                        self.assertFalse(res.passed, msg=f"{name}/{flavor} unexpectedly passed")
            finally:
                zf.close()
                tmpdir.cleanup()

    def test_window_clipboard_and_broad_ime_reads_rejected_in_binary_and_stub_dex(self) -> None:
        forbidden_binary_cases = {
            "window_info_type": _build_minimal_dex(
                types=("Landroid/view/accessibility/AccessibilityWindowInfo;",)
            ),
            "clipboard_listener_type": _build_minimal_dex(
                types=("Landroid/content/ClipboardManager$OnPrimaryClipChangedListener;",)
            ),
            "getRootInActiveWindow": _build_minimal_dex(
                methods=(("Lapp/walkie/android/DirectInputService;", "getRootInActiveWindow"),)
            ),
            "getWindows": _build_minimal_dex(
                methods=(("Landroid/accessibilityservice/AccessibilityService;", "getWindows"),)
            ),
            "getWindowsOnAllDisplays": _build_minimal_dex(
                methods=(
                    ("Landroid/accessibilityservice/AccessibilityService;", "getWindowsOnAllDisplays"),
                )
            ),
            "accessibility_findFocus": _build_minimal_dex(
                methods=(("Lapp/walkie/android/DirectInputService;", "findFocus"),)
            ),
            "accessibility_event_getSource": _build_minimal_dex(
                methods=(("Landroid/view/accessibility/AccessibilityEvent;", "getSource"),)
            ),
            "takeScreenshot": _build_minimal_dex(
                methods=(("Lapp/walkie/android/DirectInputService;", "takeScreenshot"),)
            ),
            "dispatchGesture": _build_minimal_dex(
                methods=(("Lapp/walkie/android/DirectInputService;", "dispatchGesture"),)
            ),
            "getPrimaryClip": _build_minimal_dex(
                methods=(("Landroid/content/ClipboardManager;", "getPrimaryClip"),)
            ),
            "getPrimaryClipDescription": _build_minimal_dex(
                methods=(("Landroid/content/ClipboardManager;", "getPrimaryClipDescription"),)
            ),
            "hasPrimaryClip": _build_minimal_dex(
                methods=(("Landroid/content/ClipboardManager;", "hasPrimaryClip"),)
            ),
            "addPrimaryClipChangedListener": _build_minimal_dex(
                methods=(("Landroid/content/ClipboardManager;", "addPrimaryClipChangedListener"),)
            ),
            "clipboard_getText": _build_minimal_dex(
                methods=(("Landroid/content/ClipboardManager;", "getText"),)
            ),
            "clipboard_hasText": _build_minimal_dex(
                methods=(("Landroid/content/ClipboardManager;", "hasText"),)
            ),
            "getTextBeforeCursor": _build_minimal_dex(
                methods=(("Landroid/view/inputmethod/InputConnection;", "getTextBeforeCursor"),)
            ),
            "getTextAfterCursor": _build_minimal_dex(
                methods=(("Landroid/view/inputmethod/InputConnection;", "getTextAfterCursor"),)
            ),
            "getExtractedText": _build_minimal_dex(
                methods=(("Landroid/view/inputmethod/InputConnection;", "getExtractedText"),)
            ),
            "input_connection_getSelectedText": _build_minimal_dex(
                methods=(("Landroid/view/inputmethod/InputConnection;", "getSelectedText"),)
            ),
            "raw_stub_getPrimaryClip": b"dex\n039\x00getPrimaryClip",
            "raw_stub_getRootInActiveWindow": b"dex\n039\x00getRootInActiveWindow",
        }
        for name, dex_bytes in forbidden_binary_cases.items():
            tmpdir, zf = self._open_apk_with_dex({"classes.dex": dex_bytes})
            try:
                with self.subTest(case=name):
                    res = vp.check_no_window_or_clipboard_reads(zf)
                    self.assertFalse(res.passed, msg=f"Case {name!r} unexpectedly passed: {res.details}")
            finally:
                zf.close()
                tmpdir.cleanup()

    def test_missing_dex_fails_closed(self) -> None:
        tmpdir, zf = self._open_apk_with_dex({"AndroidManifest.xml": b"stub"})
        try:
            self.assertFalse(vp.check_surrounding_text_isolation(zf, "full").passed)
            self.assertFalse(vp.check_surrounding_text_isolation(zf, "assisted").passed)
            self.assertFalse(vp.check_no_window_or_clipboard_reads(zf).passed)
        finally:
            zf.close()
            tmpdir.cleanup()


class VerifyApkManifestPipelineTest(unittest.TestCase):
    def _run_verify_apk(
        self,
        manifest_xmltree: str,
        *,
        flavor: str,
        aapt_perms: set[str],
        dex_bytes: bytes = b"dex\n039\x00clean",
        resources_text: str = DEFAULT_AAPT_RESOURCES,
        extra_xml_trees: dict[str, str] | None = None,
    ) -> dict[str, vp.CheckResult]:
        manifest_roots = vp.parse_xmltree(manifest_xmltree)
        res_table = vp.parse_resources_output(resources_text)
        xml_trees: dict[str, str] = {
            "res/4j.xml": _build_data_extraction_rules_xml(),
            "res/qg.xml": DIRECT_INPUT_SERVICE_XML_AAPT,
        }
        if extra_xml_trees is not None:
            xml_trees.update(extra_xml_trees)

        def _fake_dump_xmltree(_apk: Path, internal_xml_path: str) -> list[vp.XmlNode]:
            if internal_xml_path == "AndroidManifest.xml":
                return manifest_roots
            return vp.parse_xmltree(xml_trees[internal_xml_path])

        with tempfile.TemporaryDirectory(prefix="walkie-verify-privacy-") as tmpdir:
            apk_path = Path(tmpdir) / "synthetic.apk"
            with zipfile.ZipFile(apk_path, "w") as zf:
                zf.writestr("classes.dex", dex_bytes)
                for xml_path in xml_trees:
                    zf.writestr(xml_path, b"binary-xml-stub")
            with (
                mock.patch.object(vp, "find_aapt", return_value=(Path("/fake/aapt"), False)),
                mock.patch.object(vp.AaptRunner, "dump_xmltree", side_effect=_fake_dump_xmltree),
                mock.patch.object(vp.AaptRunner, "dump_resources", return_value=res_table),
                mock.patch.object(
                    vp.AaptRunner,
                    "dump_permissions",
                    return_value=("app.walkie.android", aapt_perms),
                ),
                mock.patch.object(
                    vp,
                    "check_native_library",
                    return_value=vp.CheckResult("native_arm64_library", True, ["stubbed"]),
                ),
                mock.patch.object(
                    vp,
                    "check_persian_model",
                    return_value=vp.CheckResult("persian_model_asset", True, ["stubbed"]),
                ),
                mock.patch.object(
                    vp,
                    "check_vad_model",
                    return_value=vp.CheckResult("vad_model_asset", True, ["stubbed"]),
                ),
            ):
                results, _ = vp.verify_apk(apk_path, flavor=flavor)
        return {res.name: res for res in results}

    def test_all_four_flavors_enforce_data_extraction_rules_and_pass_valid(self) -> None:
        flavor_specs = {
            "full": (
                OFFLINE_PERMS,
                "\n".join((MAIN_ACTIVITY_AAPT, DICTATION_SERVICE_AAPT, DIRECT_INPUT_SERVICE_AAPT)),
                _build_minimal_dex(
                    methods=(
                        (
                            "Landroid/accessibilityservice/InputMethod$AccessibilityInputConnection;",
                            "commitText",
                        ),
                    )
                ),
            ),
            "clipboard": (
                OFFLINE_PERMS,
                "\n".join((MAIN_ACTIVITY_AAPT, DICTATION_SERVICE_AAPT)),
                _build_minimal_dex(
                    methods=(("Landroid/content/ClipboardManager;", "setPrimaryClip"),)
                ),
            ),
            "connected": (
                ONLINE_PERMS,
                "\n".join((MAIN_ACTIVITY_AAPT, DICTATION_SERVICE_AAPT, TEXT_EDITOR_ACTIVITY_AAPT)),
                _build_minimal_dex(
                    methods=(("Landroid/content/ClipboardManager;", "setPrimaryClip"),)
                ),
            ),
            "assisted": (
                ONLINE_PERMS,
                "\n".join(
                    (
                        MAIN_ACTIVITY_AAPT,
                        DICTATION_SERVICE_AAPT,
                        DIRECT_INPUT_SERVICE_AAPT,
                        TEXT_EDITOR_ACTIVITY_AAPT,
                    )
                ),
                _build_minimal_dex(
                    types=("Landroid/view/inputmethod/SurroundingText;",),
                    methods=(
                        (
                            "Landroid/accessibilityservice/InputMethod$AccessibilityInputConnection;",
                            "commitText",
                        ),
                        (
                            "Landroid/accessibilityservice/InputMethod$AccessibilityInputConnection;",
                            "getSurroundingText",
                        ),
                        ("Landroid/view/inputmethod/SurroundingText;", "getText"),
                        ("Landroid/content/ClipboardManager;", "setPrimaryClip"),
                    ),
                ),
            ),
        }
        for flavor, (perms, children, dex_bytes) in flavor_specs.items():
            with self.subTest(flavor=flavor, case="valid"):
                results = self._run_verify_apk(
                    _build_aapt_manifest(permissions=tuple(sorted(perms)), app_children_xml=children),
                    flavor=flavor,
                    aapt_perms=perms,
                    dex_bytes=dex_bytes,
                )
                self.assertIn("data_extraction_rules", results)
                self.assertIn("surrounding_text_isolation", results)
                self.assertIn("no_window_or_clipboard_reads", results)
                self.assertTrue(all(r.passed for r in results.values()), msg=results)

            with self.subTest(flavor=flavor, case="missing_manifest_attr"):
                results = self._run_verify_apk(
                    _build_aapt_manifest(
                        permissions=tuple(sorted(perms)),
                        data_extraction_rules_attr=None,
                        app_children_xml=children,
                    ),
                    flavor=flavor,
                    aapt_perms=perms,
                    dex_bytes=dex_bytes,
                )
                self.assertFalse(results["data_extraction_rules"].passed)

            with self.subTest(flavor=flavor, case="weakened_xml"):
                results = self._run_verify_apk(
                    _build_aapt_manifest(permissions=tuple(sorted(perms)), app_children_xml=children),
                    flavor=flavor,
                    aapt_perms=perms,
                    dex_bytes=dex_bytes,
                    extra_xml_trees={
                        "res/4j.xml": _build_data_extraction_rules_xml(include_device=False)
                    },
                )
                self.assertFalse(results["data_extraction_rules"].passed)

    def test_assisted_enforces_strict_accessibility_permissions_and_dex_guards(self) -> None:
        assisted_children = "\n".join(
            (
                MAIN_ACTIVITY_AAPT,
                DICTATION_SERVICE_AAPT,
                DIRECT_INPUT_SERVICE_AAPT,
                TEXT_EDITOR_ACTIVITY_AAPT,
            )
        )
        assisted_manifest = _build_aapt_manifest(
            permissions=tuple(sorted(ONLINE_PERMS)),
            app_children_xml=assisted_children,
        )

        # Missing INTERNET fails assisted
        no_net = self._run_verify_apk(
            _build_aapt_manifest(
                permissions=tuple(sorted(OFFLINE_PERMS)),
                app_children_xml=assisted_children,
            ),
            flavor="assisted",
            aapt_perms=OFFLINE_PERMS,
        )
        self.assertFalse(no_net["api_internet_permission"].passed)

        # Broadened accessibility XML (window retrieval / extra flag / event listening) fails assisted
        bad_a11y_xmls = {
            "window_content": """\
N: android=http://schemas.android.com/apk/res/android
  E: accessibility-service (line=12)
    A: android:accessibilityFlags(0x01010384)=(type 0x11)0x8000
    A: android:canRetrieveWindowContent(0x01010385)=(type 0x12)0xffffffff
""",
            "interactive_windows_flag": """\
N: android=http://schemas.android.com/apk/res/android
  E: accessibility-service (line=12)
    A: android:accessibilityFlags(0x01010384)=(type 0x11)0x8040
    A: android:canRetrieveWindowContent(0x01010385)=(type 0x12)0x0
""",
            "event_types": """\
N: android=http://schemas.android.com/apk/res/android
  E: accessibility-service (line=12)
    A: android:accessibilityFlags(0x01010384)=(type 0x11)0x8000
    A: android:accessibilityEventTypes(0x01010380)=(type 0x11)0x10
""",
        }
        for name, bad_xml in bad_a11y_xmls.items():
            with self.subTest(bad_a11y=name):
                results = self._run_verify_apk(
                    assisted_manifest,
                    flavor="assisted",
                    aapt_perms=ONLINE_PERMS,
                    extra_xml_trees={"res/qg.xml": bad_xml},
                )
                self.assertFalse(results["accessibility_service"].passed)

        # Clipboard or window reads in DEX fail assisted even though getSurroundingText is allowed
        for bad_method in (
            ("Landroid/content/ClipboardManager;", "getPrimaryClip"),
            ("Lapp/walkie/android/DirectInputService;", "getRootInActiveWindow"),
            ("Landroid/accessibilityservice/AccessibilityService;", "getWindows"),
        ):
            with self.subTest(bad_method=bad_method):
                dex = _build_minimal_dex(
                    methods=(
                        (
                            "Landroid/accessibilityservice/InputMethod$AccessibilityInputConnection;",
                            "getSurroundingText",
                        ),
                        bad_method,
                    )
                )
                results = self._run_verify_apk(
                    assisted_manifest,
                    flavor="assisted",
                    aapt_perms=ONLINE_PERMS,
                    dex_bytes=dex,
                )
                self.assertTrue(results["surrounding_text_isolation"].passed)
                self.assertFalse(results["no_window_or_clipboard_reads"].passed)

    def test_connected_and_clipboard_retain_accessibility_and_surrounding_text_guards(self) -> None:
        connected_manifest = _build_aapt_manifest(
            permissions=tuple(sorted(ONLINE_PERMS)),
            app_children_xml="\n".join(
                (MAIN_ACTIVITY_AAPT, DICTATION_SERVICE_AAPT, TEXT_EDITOR_ACTIVITY_AAPT)
            ),
        )
        results = self._run_verify_apk(connected_manifest, flavor="connected", aapt_perms=ONLINE_PERMS)
        self.assertTrue(all(r.passed for r in results.values()), msg=results)

        # Connected must still reject AccessibilityService APIs in DEX.
        bad_a11y_dex = self._run_verify_apk(
            connected_manifest,
            flavor="connected",
            aapt_perms=ONLINE_PERMS,
            dex_bytes=b"dex\n039\x00Landroid/accessibilityservice/AccessibilityService;",
        )
        self.assertFalse(bad_a11y_dex["clipboard_only_no_accessibility_service"].passed)

        # Connected, clipboard, and full must reject getSurroundingText in DEX.
        surrounding_dex = _build_minimal_dex(
            methods=(
                (
                    "Landroid/accessibilityservice/InputMethod$AccessibilityInputConnection;",
                    "getSurroundingText",
                ),
            )
        )
        bad_connected = self._run_verify_apk(
            connected_manifest,
            flavor="connected",
            aapt_perms=ONLINE_PERMS,
            dex_bytes=surrounding_dex,
        )
        self.assertFalse(bad_connected["surrounding_text_isolation"].passed)

        full_manifest = _build_aapt_manifest(
            permissions=tuple(sorted(OFFLINE_PERMS)),
            app_children_xml="\n".join(
                (MAIN_ACTIVITY_AAPT, DICTATION_SERVICE_AAPT, DIRECT_INPUT_SERVICE_AAPT)
            ),
        )
        bad_full = self._run_verify_apk(
            full_manifest,
            flavor="full",
            aapt_perms=OFFLINE_PERMS,
            dex_bytes=surrounding_dex,
        )
        self.assertFalse(bad_full["surrounding_text_isolation"].passed)

    def test_cross_flavor_manifests_fail_every_other_flavor(self) -> None:
        flavor_manifests = {
            "full": (
                OFFLINE_PERMS,
                _build_aapt_manifest(
                    permissions=tuple(sorted(OFFLINE_PERMS)),
                    app_children_xml="\n".join(
                        (MAIN_ACTIVITY_AAPT, DICTATION_SERVICE_AAPT, DIRECT_INPUT_SERVICE_AAPT)
                    ),
                ),
            ),
            "clipboard": (
                OFFLINE_PERMS,
                _build_aapt_manifest(
                    permissions=tuple(sorted(OFFLINE_PERMS)),
                    app_children_xml="\n".join((MAIN_ACTIVITY_AAPT, DICTATION_SERVICE_AAPT)),
                ),
            ),
            "connected": (
                ONLINE_PERMS,
                _build_aapt_manifest(
                    permissions=tuple(sorted(ONLINE_PERMS)),
                    app_children_xml="\n".join(
                        (MAIN_ACTIVITY_AAPT, DICTATION_SERVICE_AAPT, TEXT_EDITOR_ACTIVITY_AAPT)
                    ),
                ),
            ),
            "assisted": (
                ONLINE_PERMS,
                _build_aapt_manifest(
                    permissions=tuple(sorted(ONLINE_PERMS)),
                    app_children_xml="\n".join(
                        (
                            MAIN_ACTIVITY_AAPT,
                            DICTATION_SERVICE_AAPT,
                            DIRECT_INPUT_SERVICE_AAPT,
                            TEXT_EDITOR_ACTIVITY_AAPT,
                        )
                    ),
                ),
            ),
        }
        for src_flavor, (perms, manifest_text) in flavor_manifests.items():
            for target_flavor in flavor_manifests:
                if src_flavor == target_flavor:
                    continue
                with self.subTest(src=src_flavor, target=target_flavor):
                    results = self._run_verify_apk(
                        manifest_text,
                        flavor=target_flavor,
                        aapt_perms=perms,
                    )
                    self.assertFalse(
                        all(r.passed for r in results.values()),
                        msg=f"{src_flavor} manifest unexpectedly passed as {target_flavor}",
                    )

    def test_cli_accepts_assisted_flavor_and_rejects_unknown_flavor(self) -> None:
        with tempfile.TemporaryDirectory(prefix="walkie-cli-") as tmpdir:
            missing_apk = Path(tmpdir) / "missing.apk"
            stdout_buf = io.StringIO()
            with (
                mock.patch.object(
                    vp,
                    "verify_apk",
                    return_value=([vp.CheckResult("ok", True, [])], "fake-aapt"),
                ) as mocked,
                contextlib.redirect_stdout(stdout_buf),
            ):
                rc = vp.main(["--flavor", "assisted", "--json", str(missing_apk)])
            self.assertEqual(rc, 0)
            mocked.assert_called_once_with(missing_apk, aapt_path=None, flavor="assisted")

            stderr_buf = io.StringIO()
            with contextlib.redirect_stderr(stderr_buf), self.assertRaises(SystemExit) as ctx:
                vp.main(["--flavor", "unknown", str(missing_apk)])
            self.assertEqual(ctx.exception.code, 2)


class PackagingScriptsContractTest(unittest.TestCase):
    def test_scripts_have_valid_bash_syntax(self) -> None:
        for script in (BUILD_APK_SCRIPT, SIGN_PREVIEW_SCRIPT):
            with self.subTest(script=script.name):
                proc = subprocess.run(
                    ["bash", "-n", str(script)],
                    capture_output=True,
                    text=True,
                    check=False,
                )
                self.assertEqual(proc.returncode, 0, msg=proc.stderr)

    def test_build_apk_script_supports_assisted_flavor_flag(self) -> None:
        text = BUILD_APK_SCRIPT.read_text(encoding="utf-8")
        self.assertIn("--assisted) flavor=assisted; variant=Assisted ;;", text)
        self.assertIn('exec bash "$SCRIPT_DIR/sign-preview.sh" "$KEYSTORE" "$flavor"', text)

    def test_sign_preview_script_supports_assisted_suffix_and_rejects_unknown_flavor(self) -> None:
        text = SIGN_PREVIEW_SCRIPT.read_text(encoding="utf-8")
        self.assertIn('assisted) suffix="-assisted" ;;', text)
        self.assertIn("expected_cert=5d3d449cf755a5f6d31357b961c0790bb0bd95f5bf418ffc3b360e2d0de2f9fb", text)
        self.assertIn(r"package: name='app\.walkie\.android'", text)
        self.assertIn('python3 tests/verify_privacy.py --flavor "$flavor" --aapt "$tools/aapt" "$unsigned"', text)
        self.assertIn('python3 tests/verify_privacy.py --flavor "$flavor" --aapt "$tools/aapt" "$signed"', text)

        proc = subprocess.run(
            ["bash", str(SIGN_PREVIEW_SCRIPT), "/nonexistent/keystore.p12", "invalid"],
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertNotEqual(proc.returncode, 0)
        self.assertIn("Unexpected signing flavor", proc.stderr)


if __name__ == "__main__":
    unittest.main()
