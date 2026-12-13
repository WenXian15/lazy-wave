#!/usr/bin/env python3
"""
lazy-wave live Verdi NPI bridge (JSON-Lines IPC over stdin/stdout).

Uses Synopsys Verdi's `pynpi` ($VERDI_HOME/share/NPI/python) to query a compiled
`simv.daidir` (KDB) for exact elaborated module types, signal drivers/loads,
enum type maps, and source file:line locations.

All protocol responses are prefixed with `@@LW_NPI@@` so any Synopsys / FlexLM
stdout chatter is cleanly ignored by lazy-wave.
"""

import json
import os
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
    """Best-effort file & line extraction across Verdi pynpi versions."""
    if obj is None:
        return None, None
    for attr in ("file_line_no", "file_line", "def_file_line"):
        fn = getattr(obj, attr, None)
        if callable(fn):
            try:
                res = fn()
                if isinstance(res, (tuple, list)) and len(res) >= 2:
                    return str(res[0] or ""), int(res[1] or 0)
            except Exception:
                pass
    file_name = None
    line_no = None
    for attr in ("file_name", "def_file_name", "file"):
        fn = getattr(obj, attr, None)
        if callable(fn):
            try:
                v = fn()
                if v:
                    file_name = str(v)
                    break
            except Exception:
                pass
    for attr in ("line_no", "def_line_no", "line"):
        fn = getattr(obj, attr, None)
        if callable(fn):
            try:
                v = fn()
                if v:
                    line_no = int(v)
                    break
            except Exception:
                pass
    return file_name, line_no


def call_first(obj, names, *args):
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
        for mod_name in ("netlist", "nl"):
            try:
                mod = __import__("pynpi." + mod_name, fromlist=[mod_name])
                self.nl = mod
                break
            except Exception:
                continue
        if self.nl is None:
            raise RuntimeError("Neither pynpi.netlist nor pynpi.nl could be imported")
        self.initialized = False
        self.daidir = None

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

        top_instances = []
        scope_modules = {}

        tops = call_first(self.nl, ("top_inst_list", "top_list", "get_top_inst_list")) or []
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
        def_name = call_first(inst, ("def_name", "module_name", "cell_name"))
        if full and def_name:
            out_map[str(full)] = str(def_name)
        children = call_first(inst, ("inst_list", "child_inst_list", "sub_inst_list")) or []
        for ch in children:
            self._walk_inst(ch, out_map, depth + 1, max_depth)

    def _lookup_sig(self, sig_path):
        sig = call_first(
            self.nl,
            ("sig_by_name", "get_sig", "net_by_name", "get_port", "handle_by_name"),
            sig_path,
        )
        return sig

    def _collect_endpoints(self, sig_path, kind):
        sig = self._lookup_sig(sig_path)
        matches = []
        seen = set()

        if sig is not None:
            method_names = (
                ("driver_list", "active_driver_list", "drivers")
                if kind == "driver"
                else ("load_list", "loads")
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

            # Always include the elaborated declaration location as fallback/context
            fpath, lno = extract_file_line(sig)
            if fpath and lno and (fpath, lno) not in seen:
                matches.append(
                    {
                        "file": fpath,
                        "line": lno,
                        "kind": "npi_declaration",
                        "text": read_line_text(fpath, lno) or sig_path,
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
