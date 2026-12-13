#!/usr/bin/env python3
"""
lazy-wave live Verdi NPI bridge (JSON-Lines IPC over stdin/stdout).

Uses Synopsys Verdi's `pynpi` ($VERDI_HOME/share/NPI/python) — supporting
`npisys`, `netlist`/`nl`, and `lang` across Verdi versions — to query a compiled
`simv.daidir` (KDB) for elaborated module types, signal drivers/loads,
enum type maps, and exact source file:line locations.

All protocol responses are prefixed with `@@LW_NPI@@` so any Synopsys / FlexLM
stdout chatter is cleanly ignored by lazy-wave.
"""

import json
import os
import re
import sys

PREFIX = "@@LW_NPI@@"


def _add_verdi_python_path():
    for env_var in ("VERDI_HOME", "NOVAS_HOME", "NPI_HOME"):
        root = os.environ.get(env_var)
        if not root:
            continue
        for sub in (
            os.path.join("share", "NPI", "python"),
            os.path.join("share", "NPI", "python3"),
            os.path.join("share", "NPI", "lib", "LINUX64"),
            os.path.join("share", "NPI", "lib", "linux64"),
        ):
            p = os.path.join(root, sub)
            if os.path.isdir(p) and p not in sys.path:
                sys.path.insert(0, p)


def emit(obj):
    sys.stdout.write(PREFIX + json.dumps(obj) + "\n")
    sys.stdout.flush()


def emit_error(msg):
    emit({"ok": False, "error": str(msg)})


def read_line_text(file_path, line_no):
    if not file_path or not line_no or line_no <= 0:
        return ""
    try:
        with open(file_path, "r", encoding="utf-8", errors="replace") as f:
            for idx, text in enumerate(f, start=1):
                if idx == line_no:
                    return text.strip()
    except OSError:
        return ""
    return ""


def find_signal_in_file(file_path, base_name):
    """Fallback scan inside the exact elaborated module file resolved by NPI."""
    if not file_path or not base_name or not os.path.isfile(file_path):
        return []
    esc = re.escape(base_name)
    re_assign = re.compile(rf"\bassign\s+{esc}\b")
    re_nb = re.compile(rf"\b{esc}\s*(\[[^\]]*\])?\s*<=")
    re_blk = re.compile(rf"\b{esc}\s*(\[[^\]]*\])?\s*=[^=]")
    re_decl = re.compile(rf"\b(logic|reg|wire|input|output|inout|bit|int)\b[^;]*\b{esc}\b")

    drivers = []
    decls = []
    try:
        with open(file_path, "r", encoding="utf-8", errors="replace") as f:
            for idx, raw in enumerate(f, start=1):
                code = raw.split("//", 1)[0]
                if re_assign.search(code):
                    drivers.append({"file": file_path, "line": idx, "kind": "npi_file_assign", "text": raw.strip()})
                elif re_nb.search(code):
                    drivers.append({"file": file_path, "line": idx, "kind": "npi_file_nb", "text": raw.strip()})
                elif re_blk.search(code) and "if" not in code and "while" not in code:
                    drivers.append({"file": file_path, "line": idx, "kind": "npi_file_blk", "text": raw.strip()})
                elif re_decl.search(code):
                    decls.append({"file": file_path, "line": idx, "kind": "npi_file_decl", "text": raw.strip()})
    except OSError:
        return []
    return (drivers + decls)[:12]


def read_snippet(file_path, center_line, radius):
    try:
        with open(file_path, "r", encoding="utf-8", errors="replace") as f:
            all_lines = [l.rstrip("\r\n") for l in f]
    except OSError as e:
        return None, str(e)
    if not all_lines:
        return None, "empty file"
    center = max(1, min(center_line, len(all_lines)))
    start = max(1, center - radius)
    end = min(len(all_lines), center + radius)
    lines = [[ln, all_lines[ln - 1]] for ln in range(start, end + 1)]
    return {
        "file": file_path,
        "center_line": center,
        "start_line": start,
        "lines": lines,
    }, None


def extract_file_line(obj):
    """Best-effort file & line extraction across Verdi pynpi (netlist/nl/lang) versions."""
    if obj is None:
        return None, None
    for attr in ("file_line_no", "file_line", "def_file_line", "decl_file_line", "inst_file_line"):
        fn = getattr(obj, attr, None)
        if callable(fn):
            try:
                res = fn()
                if isinstance(res, (tuple, list)) and len(res) >= 2 and res[0]:
                    return str(res[0]), max(1, int(res[1] or 1))
            except Exception:
                pass
    file_name = None
    line_no = None
    for attr in ("file_name", "def_file_name", "decl_file_name", "file", "full_file_name"):
        fn = getattr(obj, attr, None)
        if callable(fn):
            try:
                v = fn()
                if v:
                    file_name = str(v)
                    break
            except Exception:
                pass
    for attr in ("line_no", "def_line_no", "decl_line_no", "line", "begin_line_no"):
        fn = getattr(obj, attr, None)
        if callable(fn):
            try:
                v = fn()
                if v:
                    line_no = int(v)
                    break
            except Exception:
                pass
    if file_name:
        return file_name, max(1, line_no or 1)
    return None, None


def call_first(obj, names, *args):
    if obj is None:
        return None
    for name in names:
        fn = getattr(obj, name, None)
        if callable(fn):
            try:
                res = fn(*args)
                if res is not None:
                    return res
            except Exception:
                pass
    return None


class VerdiNpiSession:
    def __init__(self):
        _add_verdi_python_path()
        try:
            from pynpi import npisys
        except Exception as e:
            raise RuntimeError(
                f"Failed to import pynpi (check VERDI_HOME/share/NPI/python): {e}"
            )
        self.npisys = npisys
        self.nl = None
        self.lang = None
        for mod_name in ("netlist", "nl"):
            try:
                self.nl = __import__("pynpi." + mod_name, fromlist=[mod_name])
                break
            except Exception:
                continue
        for mod_name in ("lang", "hdl"):
            try:
                self.lang = __import__("pynpi." + mod_name, fromlist=[mod_name])
                break
            except Exception:
                continue
        if self.nl is None and self.lang is None:
            raise RuntimeError("Could not import pynpi.netlist, pynpi.nl, or pynpi.lang")
        self.initialized = False
        self.daidir = None
        self.scope_files = {}

    def open(self, daidir):
        if self.initialized:
            self.close()
        ok = self.npisys.init(["lazy-wave-npi-bridge"])
        if ok is False:
            raise RuntimeError("npisys.init() failed (check Verdi/NPI license)")
        self.initialized = True
        loaded = self.npisys.load_design(["-dbdir", daidir])
        if loaded is False:
            self.close()
            raise RuntimeError(f"npisys.load_design(-dbdir {daidir}) failed")
        self.daidir = daidir
        self.scope_files = {}

        top_instances = []
        scope_modules = {}

        tops = (
            call_first(self.nl, ("top_inst_list", "top_list", "get_top_inst_list"))
            or call_first(self.lang, ("top_inst_list", "top_list", "top_scope_list"))
            or []
        )
        for inst in tops:
            full = call_first(inst, ("full_name", "name"))
            if full:
                top_instances.append(str(full))
            self._walk_inst(inst, scope_modules, depth=0, max_depth=8)

        return {
            "ok": True,
            "daidir": daidir,
            "top_instances": top_instances,
            "scope_modules": scope_modules,
        }

    def _walk_inst(self, inst, out_map, depth, max_depth):
        if inst is None or depth > max_depth or len(out_map) >= 4000:
            return
        full = call_first(inst, ("full_name", "name"))
        def_name = call_first(inst, ("def_name", "module_name", "cell_name", "type_name"))
        if full:
            full_s = str(full)
            if def_name:
                out_map[full_s] = str(def_name)
            fpath, lno = extract_file_line(inst)
            if fpath:
                self.scope_files[full_s] = (fpath, lno or 1)
        children = call_first(inst, ("inst_list", "child_inst_list", "sub_inst_list", "scope_list")) or []
        for ch in children:
            self._walk_inst(ch, out_map, depth + 1, max_depth)

    def _lookup_sig(self, sig_path):
        sig = call_first(
            self.nl,
            ("sig_by_name", "get_sig", "net_by_name", "get_port", "handle_by_name"),
            sig_path,
        )
        if sig is None and self.lang is not None:
            sig = call_first(
                self.lang,
                ("handle_by_name", "sig_by_name", "hdl_by_name", "obj_by_name"),
                sig_path,
            )
        return sig

    def _lookup_inst(self, scope_path):
        if not scope_path:
            return None
        inst = call_first(
            self.nl,
            ("inst_by_name", "get_inst", "handle_by_name"),
            scope_path,
        )
        if inst is None and self.lang is not None:
            inst = call_first(
                self.lang,
                ("handle_by_name", "inst_by_name", "scope_by_name", "hdl_by_name"),
                scope_path,
            )
        return inst

    def _collect_endpoints(self, sig_path, kind):
        sig = self._lookup_sig(sig_path)
        matches = []
        seen = set()

        if sig is not None:
            method_names = (
                ("driver_list", "active_driver_list", "drivers", "get_drivers")
                if kind == "driver"
                else ("load_list", "loads", "get_loads")
            )
            items = call_first(sig, method_names) or []
            for item in items:
                fpath, lno = extract_file_line(item)
                if fpath and lno:
                    key = (fpath, lno)
                    if key in seen:
                        continue
                    seen.add(key)
                    matches.append(
                        {
                            "file": fpath,
                            "line": lno,
                            "kind": f"npi_{kind}",
                            "text": read_line_text(fpath, lno)
                            or str(call_first(item, ("full_name", "name")) or ""),
                        }
                    )

            fpath, lno = extract_file_line(sig)
            if fpath and lno and (fpath, lno) not in seen:
                seen.add((fpath, lno))
                matches.append(
                    {
                        "file": fpath,
                        "line": lno,
                        "kind": "npi_declaration",
                        "text": read_line_text(fpath, lno) or sig_path,
                    }
                )

        # Fallback: resolve the parent instance's elaborated .sv file via NPI and locate signal inside it
        if not matches and "." in sig_path:
            scope_path, leaf = sig_path.rsplit(".", 1)
            base_name = leaf.split("[", 1)[0]
            fpath, lno = self.scope_files.get(scope_path, (None, None))
            if not fpath:
                inst = self._lookup_inst(scope_path)
                fpath, lno = extract_file_line(inst)
                if fpath:
                    self.scope_files[scope_path] = (fpath, lno or 1)
            if fpath:
                file_hits = find_signal_in_file(fpath, base_name)
                if file_hits:
                    matches.extend(file_hits)
                else:
                    matches.append(
                        {
                            "file": fpath,
                            "line": lno or 1,
                            "kind": "npi_instance_def",
                            "text": read_line_text(fpath, lno or 1) or scope_path,
                        }
                    )

        return {"ok": True, "signal": sig_path, "matches": matches}

    def get_drivers(self, sig_path):
        return self._collect_endpoints(sig_path, "driver")

    def get_loads(self, sig_path):
        return self._collect_endpoints(sig_path, "load")

    def get_type_info(self, sig_path):
        sig = self._lookup_sig(sig_path)
        type_name = None
        enum_map = {}
        if sig is not None:
            tname = call_first(sig, ("type_name", "data_type_name", "sv_type_name"))
            if tname:
                type_name = str(tname)
            literals = call_first(sig, ("enum_list", "enum_literals", "enum_items")) or []
            for lit in literals:
                lname = call_first(lit, ("name",))
                lval = call_first(lit, ("value", "int_value"))
                if lname is not None and lval is not None:
                    enum_map[str(lval)] = str(lname)
        return {
            "ok": True,
            "signal": sig_path,
            "type_name": type_name,
            "enum_map": enum_map,
        }

    def close(self):
        if self.initialized:
            try:
                self.npisys.end()
            except Exception:
                pass
            self.initialized = False
            self.daidir = None


def main():
    session = None
    for raw in sys.stdin:
        raw = raw.strip()
        if not raw:
            continue
        try:
            req = json.loads(raw)
        except Exception as e:
            emit_error(f"invalid JSON request: {e}")
            continue

        op = req.get("op", "")
        if op == "close":
            if session is not None:
                session.close()
            emit({"ok": True})
            break

        try:
            if session is None:
                session = VerdiNpiSession()

            if op == "open":
                daidir = req.get("daidir", "")
                if not daidir:
                    emit_error("missing daidir")
                else:
                    emit(session.open(daidir))
            elif op == "get_drivers":
                emit(session.get_drivers(req.get("signal", "")))
            elif op == "get_loads":
                emit(session.get_loads(req.get("signal", "")))
            elif op == "get_type_info":
                emit(session.get_type_info(req.get("signal", "")))
            elif op == "get_source":
                snip, err = read_snippet(
                    req.get("file", ""),
                    int(req.get("line", 1)),
                    int(req.get("radius", 10)),
                )
                if err:
                    emit_error(err)
                else:
                    emit({"ok": True, "snippet": snip})
            else:
                emit_error(f"unknown op: {op}")
        except Exception as e:
            emit_error(str(e))

    if session is not None:
        session.close()


if __name__ == "__main__":
    main()
