// lazy-wave native Synopsys FSDB Reader bridge (JSON-Lines IPC over stdin/stdout).
// Built against Synopsys Verdi/Novas `ffrAPI.h` + `libnffr.so` + `libnsys.so`.
// See `fsdb-bridge/build.sh` for compilation instructions.

#include "ffrAPI.h"

#include <cctype>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <iostream>
#include <string>
#include <unordered_set>
#include <vector>

static const char* PREFIX = "@@LW_JSON@@";
static const uint64_t DEFAULT_MAX_CHANGES = 50000;

struct ScopeNode {
    int32_t parent_idx = -1;
    std::string name;
    size_t signal_count = 0;
    size_t child_scope_count = 0;
};

struct VarNode {
    uint64_t idcode = 0;
    int32_t scope_idx = -1;
    std::string name;
    int32_t lbit = 0;
    int32_t rbit = 0;
};

struct TreeContext {
    std::vector<int32_t> scope_idx_stack;
    std::vector<ScopeNode> scopes;
    std::vector<VarNode> vars;
};

static void append_json_escaped(std::string& out, const std::string& s) {
    out.push_back('"');
    for (unsigned char c : s) {
        switch (c) {
            case '"':  out += "\\\""; break;
            case '\\': out += "\\\\"; break;
            case '\b': out += "\\b";  break;
            case '\f': out += "\\f";  break;
            case '\n': out += "\\n";  break;
            case '\r': out += "\\r";  break;
            case '\t': out += "\\t";  break;
            default:
                if (c < 0x20) {
                    char buf[8];
                    std::snprintf(buf, sizeof(buf), "\\u%04x", c);
                    out += buf;
                } else {
                    out.push_back(static_cast<char>(c));
                }
        }
    }
    out.push_back('"');
}

static void append_u64(std::string& out, uint64_t v) {
    char buf[24];
    char* p = buf + sizeof(buf);
    do {
        *--p = static_cast<char>('0' + (v % 10));
        v /= 10;
    } while (v != 0);
    out.append(p, static_cast<size_t>((buf + sizeof(buf)) - p));
}

static void append_i64(std::string& out, int64_t v) {
    if (v < 0) {
        out.push_back('-');
        append_u64(out, static_cast<uint64_t>(-(v + 1)) + 1ULL);
    } else {
        append_u64(out, static_cast<uint64_t>(v));
    }
}

static void emit_json(const std::string& json) {
    std::cout << PREFIX << json << '\n' << std::flush;
}

static void emit_error(const std::string& msg) {
    std::string out = "{\"ok\":false,\"error\":";
    append_json_escaped(out, msg);
    out.push_back('}');
    emit_json(out);
}

static uint64_t tag64_to_u64(const fsdbTag64& tag) {
    return (static_cast<uint64_t>(tag.H) << 32) | static_cast<uint64_t>(tag.L);
}

static fsdbTag64 u64_to_tag64(uint64_t v) {
    fsdbTag64 tag;
    tag.H = static_cast<decltype(tag.H)>(v >> 32);
    tag.L = static_cast<decltype(tag.L)>(v & 0xFFFFFFFFULL);
    return tag;
}

static bool_T tree_callback(fsdbTreeCBType cb_type, void* client_data, void* cb_data) {
    auto* ctx = static_cast<TreeContext*>(client_data);
    switch (cb_type) {
        case FSDB_TREE_CBT_SCOPE: {
            auto* sc = static_cast<fsdbTreeCBDataScope*>(cb_data);
            int32_t parent_idx = ctx->scope_idx_stack.empty() ? -1 : ctx->scope_idx_stack.back();
            if (parent_idx >= 0) {
                ctx->scopes[static_cast<size_t>(parent_idx)].child_scope_count++;
            }
            ScopeNode node;
            node.parent_idx = parent_idx;
            node.name = sc->name ? sc->name : "";
            int32_t idx = static_cast<int32_t>(ctx->scopes.size());
            ctx->scopes.push_back(std::move(node));
            ctx->scope_idx_stack.push_back(idx);
            break;
        }
        case FSDB_TREE_CBT_UPSCOPE: {
            if (!ctx->scope_idx_stack.empty()) ctx->scope_idx_stack.pop_back();
            break;
        }
        case FSDB_TREE_CBT_VAR: {
            auto* vr = static_cast<fsdbTreeCBDataVar*>(cb_data);
            const char* raw_c = vr->name ? vr->name : "";
            const char* bracket = std::strchr(raw_c, '[');
            std::string base_name = bracket ? std::string(raw_c, static_cast<size_t>(bracket - raw_c))
                                            : std::string(raw_c);

            int32_t scope_idx = ctx->scope_idx_stack.empty() ? -1 : ctx->scope_idx_stack.back();
            if (scope_idx >= 0) {
                ctx->scopes[static_cast<size_t>(scope_idx)].signal_count++;
            }

            VarNode v;
            v.idcode = static_cast<uint64_t>(vr->u.idcode);
            v.scope_idx = scope_idx;
            v.name = std::move(base_name);
            v.lbit = vr->lbitnum;
            v.rbit = vr->rbitnum;
            ctx->vars.push_back(std::move(v));
            break;
        }
        default:
            break;
    }
    return true;
}

static char fsdb_byte_to_bit(byte_T b) {
    switch (b) {
        case FSDB_BT_VCD_0: return '0';
        case FSDB_BT_VCD_1: return '1';
        case FSDB_BT_VCD_Z: return 'z';
        case FSDB_BT_VCD_X:
        default:            return 'x';
    }
}

// Minimal JSON field extractors for the bridge's tiny command schema.
static std::string extract_json_string(const std::string& line, const std::string& key) {
    std::string needle = "\"" + key + "\"";
    auto pos = line.find(needle);
    if (pos == std::string::npos) return "";
    pos = line.find(':', pos + needle.size());
    if (pos == std::string::npos) return "";
    pos = line.find('"', pos + 1);
    if (pos == std::string::npos) return "";
    std::string out;
    for (size_t i = pos + 1; i < line.size(); ++i) {
        if (line[i] == '\\' && i + 1 < line.size()) {
            out.push_back(line[++i]);
        } else if (line[i] == '"') {
            break;
        } else {
            out.push_back(line[i]);
        }
    }
    return out;
}

static bool extract_u64_opt(const std::string& line, const std::string& key, uint64_t& out) {
    std::string needle = "\"" + key + "\"";
    auto pos = line.find(needle);
    if (pos == std::string::npos) return false;
    pos = line.find(':', pos + needle.size());
    if (pos == std::string::npos) return false;
    ++pos;
    while (pos < line.size() && std::isspace(static_cast<unsigned char>(line[pos]))) ++pos;
    if (pos >= line.size() || !std::isdigit(static_cast<unsigned char>(line[pos]))) return false;
    uint64_t v = 0;
    while (pos < line.size() && std::isdigit(static_cast<unsigned char>(line[pos]))) {
        v = v * 10 + static_cast<uint64_t>(line[pos] - '0');
        ++pos;
    }
    out = v;
    return true;
}

static std::vector<uint64_t> extract_u64_array(const std::string& line, const std::string& key) {
    std::vector<uint64_t> out;
    std::string needle = "\"" + key + "\"";
    auto pos = line.find(needle);
    if (pos == std::string::npos) return out;
    auto lb = line.find('[', pos + needle.size());
    auto rb = line.find(']', lb == std::string::npos ? pos : lb);
    if (lb == std::string::npos || rb == std::string::npos) return out;
    size_t i = lb + 1;
    while (i < rb) {
        while (i < rb && !std::isdigit(static_cast<unsigned char>(line[i]))) ++i;
        if (i >= rb) break;
        uint64_t v = 0;
        while (i < rb && std::isdigit(static_cast<unsigned char>(line[i]))) {
            v = v * 10 + static_cast<uint64_t>(line[i] - '0');
            ++i;
        }
        out.push_back(v);
    }
    return out;
}

int main() {
    std::ios::sync_with_stdio(false);
    std::cin.tie(nullptr);

    ffrObject* fsdb_obj = nullptr;
    uint64_t fsdb_min_t = 0;
    uint64_t fsdb_max_t = 0;
    std::unordered_set<uint64_t> nffr_loaded_ids;
    std::string line;

    while (std::getline(std::cin, line)) {
        if (line.empty()) continue;
        std::string op = extract_json_string(line, "op");

        if (op == "close") {
            if (fsdb_obj) {
                fsdb_obj->ffrClose();
                fsdb_obj = nullptr;
            }
            nffr_loaded_ids.clear();
            emit_json("{\"ok\":true}");
            break;
        }

        if (op == "open") {
            if (fsdb_obj) {
                fsdb_obj->ffrClose();
                fsdb_obj = nullptr;
            }
            nffr_loaded_ids.clear();

            std::string path = extract_json_string(line, "path");
            if (path.empty()) {
                emit_error("missing path");
                continue;
            }

            TreeContext ctx;
            ctx.scopes.reserve(4096);
            ctx.vars.reserve(65536);

            fsdb_obj = ffrObject::ffrOpen3(const_cast<char*>(path.c_str()));
            if (!fsdb_obj) {
                emit_error("ffrOpen3 failed for: " + path);
                continue;
            }

            fsdb_obj->ffrSetTreeCBFunc(tree_callback, &ctx);
            fsdb_obj->ffrReadScopeVarTree();

            fsdbTag64 min_tag{0, 0};
            fsdbTag64 max_tag{0, 0};
            fsdb_obj->ffrGetMinFsdbTag64(&min_tag);
            fsdb_obj->ffrGetMaxFsdbTag64(&max_tag);
            fsdb_min_t = tag64_to_u64(min_tag);
            fsdb_max_t = tag64_to_u64(max_tag);

            const char* scale_c = fsdb_obj->ffrGetScaleUnit();
            std::string scale = (scale_c && scale_c[0]) ? std::string(scale_c) : "1ns";

            // Compact tuple-array payload (~7x smaller & faster than verbose per-var objects):
            //   scopes_c: [[parent_idx, name, signal_count, child_scope_count], ...]
            //   vars_c:   [[idcode, scope_idx, name, lbit, rbit], ...]
            std::string out;
            out.reserve(ctx.scopes.size() * 24 + ctx.vars.size() * 30 + 128);
            out += "{\"ok\":true,\"timescale\":";
            append_json_escaped(out, scale);
            out += ",\"min_time\":";
            append_u64(out, fsdb_min_t);
            out += ",\"max_time\":";
            append_u64(out, fsdb_max_t);
            out += ",\"scopes_c\":[";
            for (size_t i = 0; i < ctx.scopes.size(); ++i) {
                const auto& s = ctx.scopes[i];
                if (i > 0) out.push_back(',');
                out.push_back('[');
                append_i64(out, s.parent_idx);
                out.push_back(',');
                append_json_escaped(out, s.name);
                out.push_back(',');
                append_u64(out, s.signal_count);
                out.push_back(',');
                append_u64(out, s.child_scope_count);
                out.push_back(']');
            }
            out += "],\"vars_c\":[";
            for (size_t i = 0; i < ctx.vars.size(); ++i) {
                const auto& v = ctx.vars[i];
                if (i > 0) out.push_back(',');
                out.push_back('[');
                append_u64(out, v.idcode);
                out.push_back(',');
                append_i64(out, v.scope_idx);
                out.push_back(',');
                append_json_escaped(out, v.name);
                out.push_back(',');
                append_i64(out, v.lbit);
                out.push_back(',');
                append_i64(out, v.rbit);
                out.push_back(']');
            }
            out += "]}";
            emit_json(out);
            continue;
        }

        if (op == "load_signals") {
            if (!fsdb_obj) {
                emit_error("no FSDB file open");
                continue;
            }
            auto ids = extract_u64_array(line, "idcodes");
            uint64_t start_time = fsdb_min_t;
            uint64_t end_time = fsdb_max_t;
            uint64_t max_changes = DEFAULT_MAX_CHANGES;
            bool has_start = extract_u64_opt(line, "start_time", start_time);
            bool has_end = extract_u64_opt(line, "end_time", end_time);
            uint64_t req_max = 0;
            if (extract_u64_opt(line, "max_changes", req_max) && req_max > 0) {
                max_changes = req_max;
            }

            // Only call ffrLoadSignals for idcodes not yet loaded in libnffr.
            std::vector<uint64_t> to_load;
            to_load.reserve(ids.size());
            for (uint64_t id : ids) {
                if (nffr_loaded_ids.find(id) == nffr_loaded_ids.end()) {
                    to_load.push_back(id);
                }
            }
            if (!to_load.empty()) {
                fsdb_obj->ffrResetSignalList();
                for (uint64_t id : to_load) {
                    fsdb_obj->ffrAddToSignalList(static_cast<fsdbVarIdcode>(id));
                }
                fsdb_obj->ffrLoadSignals();
                for (uint64_t id : to_load) {
                    nffr_loaded_ids.insert(id);
                }
            }

            uint64_t req_start = has_start ? start_time : fsdb_min_t;
            uint64_t req_end = has_end ? end_time : fsdb_max_t;

            std::string out;
            out.reserve(ids.size() * 1024 + 64);
            out += "{\"ok\":true,\"signals\":[";
            for (size_t idx = 0; idx < ids.size(); ++idx) {
                uint64_t id = ids[idx];
                if (idx > 0) out.push_back(',');

                std::string changes_json;
                changes_json.reserve(512);
                uint64_t count = 0;
                uint64_t last_t = req_start;
                bool truncated = false;
                bool hit_end_bound = false;

                ffrVCTrvsHdl trvs = fsdb_obj->ffrCreateVCTraverseHandle(static_cast<fsdbVarIdcode>(id));
                if (trvs) {
                    uint32_t bit_size = trvs->ffrGetBitSize();
                    if (bit_size == 0) bit_size = 1;

                    bool positioned = false;
                    if (has_start && req_start > fsdb_min_t) {
                        fsdbTag64 start_tag = u64_to_tag64(req_start);
                        positioned = (trvs->ffrGotoXTag(&start_tag) == FSDB_RC_SUCCESS);
                        if (!positioned) {
                            positioned = (trvs->ffrGotoTheFirstVC() == FSDB_RC_SUCCESS);
                        }
                    } else {
                        positioned = (trvs->ffrGotoTheFirstVC() == FSDB_RC_SUCCESS);
                    }

                    std::string bits;
                    bits.reserve(bit_size);
                    if (positioned) {
                        do {
                            fsdbTag64 tag{0, 0};
                            byte_T* vc_ptr = nullptr;
                            if (trvs->ffrGetXTag(&tag) == FSDB_RC_SUCCESS &&
                                trvs->ffrGetVC(&vc_ptr) == FSDB_RC_SUCCESS && vc_ptr) {
                                uint64_t t = tag64_to_u64(tag);
                                if (has_end && t > req_end) {
                                    hit_end_bound = true;
                                    break;
                                }
                                if (count >= max_changes) {
                                    truncated = true;
                                    break;
                                }
                                bits.clear();
                                for (uint32_t b = 0; b < bit_size; ++b) {
                                    bits.push_back(fsdb_byte_to_bit(vc_ptr[b]));
                                }
                                if (count > 0) changes_json.push_back(',');
                                changes_json.push_back('[');
                                append_u64(changes_json, t);
                                changes_json += ",\"";
                                changes_json += bits;
                                changes_json += "\"]";
                                last_t = t;
                                count++;
                            }
                        } while (trvs->ffrGotoNextVC() == FSDB_RC_SUCCESS);
                    }
                    trvs->ffrFree();
                }

                uint64_t cov_start = req_start;
                uint64_t cov_end = truncated ? last_t : (hit_end_bound ? req_end : fsdb_max_t);
                if (cov_end < cov_start) cov_end = cov_start;

                out += "{\"idcode\":";
                append_u64(out, id);
                out += ",\"covered_start\":";
                append_u64(out, cov_start);
                out += ",\"covered_end\":";
                append_u64(out, cov_end);
                out += ",\"truncated\":";
                out += truncated ? "true" : "false";
                out += ",\"changes\":[";
                out += changes_json;
                out += "]}";
            }
            out += "]}";
            emit_json(out);
            continue;
        }

        emit_error("unknown op: " + op);
    }

    if (fsdb_obj) {
        fsdb_obj->ffrClose();
    }
    return 0;
}
