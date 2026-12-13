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
#include <sstream>
#include <string>
#include <unordered_map>
#include <vector>

static const char* PREFIX = "@@LW_JSON@@";

struct ScopeNode {
    std::string full_path;
    std::string name;
    size_t depth = 0;
    size_t signal_count = 0;
    size_t child_scope_count = 0;
};

struct VarNode {
    uint64_t idcode = 0;
    std::string full_path;
    std::string name;
    std::string display_name;
    std::string scope;
    uint32_t width = 1;
};

struct TreeContext {
    std::vector<std::string> scope_stack;
    std::vector<size_t> scope_idx_stack;
    std::vector<ScopeNode> scopes;
    std::vector<VarNode> vars;
};

static std::string json_escape(const std::string& s) {
    std::string out;
    out.reserve(s.size() + 8);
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
    return out;
}

static void emit_json(const std::string& json) {
    std::cout << PREFIX << json << "\n" << std::flush;
}

static void emit_error(const std::string& msg) {
    emit_json(std::string("{\"ok\":false,\"error\":\"") + json_escape(msg) + "\"}");
}

static uint64_t tag64_to_u64(const fsdbTag64& tag) {
    return (static_cast<uint64_t>(tag.H) << 32) | static_cast<uint64_t>(tag.L);
}

static std::string join_scope(const std::vector<std::string>& stack) {
    std::string out;
    for (size_t i = 0; i < stack.size(); ++i) {
        if (i > 0) out.push_back('.');
        out += stack[i];
    }
    return out;
}

static bool_T tree_callback(fsdbTreeCBType cb_type, void* client_data, void* cb_data) {
    auto* ctx = static_cast<TreeContext*>(client_data);
    switch (cb_type) {
        case FSDB_TREE_CBT_SCOPE: {
            auto* sc = static_cast<fsdbTreeCBDataScope*>(cb_data);
            std::string name = sc->name ? sc->name : "";
            if (!ctx->scope_idx_stack.empty()) {
                ctx->scopes[ctx->scope_idx_stack.back()].child_scope_count++;
            }
            size_t depth = ctx->scope_stack.size();
            ctx->scope_stack.push_back(name);
            ScopeNode node;
            node.name = name;
            node.full_path = join_scope(ctx->scope_stack);
            node.depth = depth;
            size_t idx = ctx->scopes.size();
            ctx->scopes.push_back(std::move(node));
            ctx->scope_idx_stack.push_back(idx);
            break;
        }
        case FSDB_TREE_CBT_UPSCOPE: {
            if (!ctx->scope_stack.empty()) ctx->scope_stack.pop_back();
            if (!ctx->scope_idx_stack.empty()) ctx->scope_idx_stack.pop_back();
            break;
        }
        case FSDB_TREE_CBT_VAR: {
            auto* vr = static_cast<fsdbTreeCBDataVar*>(cb_data);
            std::string raw_name = vr->name ? vr->name : "";
            // Strip trailing [msb:lsb] from base name if FSDB embeds it in vr->name
            std::string base_name = raw_name;
            auto bracket = raw_name.find('[');
            if (bracket != std::string::npos) {
                base_name = raw_name.substr(0, bracket);
            }
            uint32_t width = 1;
            int32_t lbit = vr->lbitnum;
            int32_t rbit = vr->rbitnum;
            if (lbit >= rbit) {
                width = static_cast<uint32_t>(lbit - rbit + 1);
            } else {
                width = static_cast<uint32_t>(rbit - lbit + 1);
            }
            if (width == 0) width = 1;

            std::string scope = join_scope(ctx->scope_stack);
            std::string full_path = scope.empty() ? base_name : (scope + "." + base_name);
            std::string display_name = base_name;
            if (width > 1) {
                display_name += "[" + std::to_string(lbit) + ":" + std::to_string(rbit) + "]";
            }

            if (!ctx->scope_idx_stack.empty()) {
                ctx->scopes[ctx->scope_idx_stack.back()].signal_count++;
            }

            VarNode v;
            v.idcode = static_cast<uint64_t>(vr->u.idcode);
            v.full_path = std::move(full_path);
            v.name = std::move(base_name);
            v.display_name = std::move(display_name);
            v.scope = std::move(scope);
            v.width = width;
            ctx->vars.push_back(std::move(v));
            break;
        }
        default:
            break;
    }
    return TRUE;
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
    std::string line;

    while (std::getline(std::cin, line)) {
        if (line.empty()) continue;
        std::string op = extract_json_string(line, "op");

        if (op == "close") {
            if (fsdb_obj) {
                fsdb_obj->ffrClose();
                fsdb_obj = nullptr;
            }
            emit_json("{\"ok\":true}");
            break;
        }

        if (op == "open") {
            if (fsdb_obj) {
                fsdb_obj->ffrClose();
                fsdb_obj = nullptr;
            }
            std::string path = extract_json_string(line, "path");
            if (path.empty()) {
                emit_error("missing path");
                continue;
            }
            if (!ffrObject::ffrIsFSDBFile(const_cast<char*>(path.c_str()))) {
                emit_error("not a valid FSDB file: " + path);
                continue;
            }

            TreeContext ctx;
            fsdb_obj = ffrObject::ffrOpen3(const_cast<char*>(path.c_str()));
            if (!fsdb_obj) {
                emit_error("ffrOpen3 failed for: " + path);
                continue;
            }

            fsdb_obj->ffrSetTreeCBFunc(tree_callback, &ctx);
            fsdb_obj->ffrReadScopeVarTree2(FALSE, FALSE);

            fsdbTag64 min_tag{0, 0};
            fsdbTag64 max_tag{0, 0};
            fsdb_obj->ffrGetMinFsdbTag64(&min_tag);
            fsdb_obj->ffrGetMaxFsdbTag64(&max_tag);
            uint64_t min_t = tag64_to_u64(min_tag);
            uint64_t max_t = tag64_to_u64(max_tag);

            const char* scale_c = fsdb_obj->ffrGetScaleUnit();
            std::string scale = (scale_c && scale_c[0]) ? std::string(scale_c) : "1ns";

            std::ostringstream oss;
            oss << "{\"ok\":true,\"timescale\":\"" << json_escape(scale) << "\""
                << ",\"min_time\":" << min_t
                << ",\"max_time\":" << max_t
                << ",\"scopes\":[";
            for (size_t i = 0; i < ctx.scopes.size(); ++i) {
                const auto& s = ctx.scopes[i];
                if (i > 0) oss << ',';
                oss << "{\"full_path\":\"" << json_escape(s.full_path) << "\""
                    << ",\"name\":\"" << json_escape(s.name) << "\""
                    << ",\"depth\":" << s.depth
                    << ",\"signal_count\":" << s.signal_count
                    << ",\"child_scope_count\":" << s.child_scope_count << "}";
            }
            oss << "],\"vars\":[";
            for (size_t i = 0; i < ctx.vars.size(); ++i) {
                const auto& v = ctx.vars[i];
                if (i > 0) oss << ',';
                oss << "{\"idcode\":" << v.idcode
                    << ",\"full_path\":\"" << json_escape(v.full_path) << "\""
                    << ",\"name\":\"" << json_escape(v.name) << "\""
                    << ",\"display_name\":\"" << json_escape(v.display_name) << "\""
                    << ",\"scope\":\"" << json_escape(v.scope) << "\""
                    << ",\"width\":" << v.width << "}";
            }
            oss << "]}";
            emit_json(oss.str());
            continue;
        }

        if (op == "load_signals") {
            if (!fsdb_obj) {
                emit_error("no FSDB file open");
                continue;
            }
            auto ids = extract_u64_array(line, "idcodes");
            fsdb_obj->ffrResetSignalList();
            for (uint64_t id : ids) {
                fsdb_obj->ffrAddToSignalList(static_cast<fsdbVarIdcode>(id));
            }
            fsdb_obj->ffrLoadSignals();

            std::ostringstream oss;
            oss << "{\"ok\":true,\"signals\":[";
            for (size_t idx = 0; idx < ids.size(); ++idx) {
                uint64_t id = ids[idx];
                if (idx > 0) oss << ',';
                oss << "{\"idcode\":" << id << ",\"changes\":[";

                ffrVCTrvsHdl trvs = fsdb_obj->ffrCreateVCTraverseHandle(static_cast<fsdbVarIdcode>(id));
                if (trvs) {
                    uint32_t bit_size = trvs->ffrGetBitSize();
                    if (bit_size == 0) bit_size = 1;
                    bool first_out = true;
                    if (trvs->ffrGotoTheFirstVC() == FSDB_RC_SUCCESS) {
                        do {
                            fsdbTag64 tag{0, 0};
                            byte_T* vc_ptr = nullptr;
                            if (trvs->ffrGetXTag(&tag) == FSDB_RC_SUCCESS &&
                                trvs->ffrGetVC(&vc_ptr) == FSDB_RC_SUCCESS && vc_ptr) {
                                uint64_t t = tag64_to_u64(tag);
                                std::string bits;
                                bits.reserve(bit_size);
                                for (uint32_t b = 0; b < bit_size; ++b) {
                                    bits.push_back(fsdb_byte_to_bit(vc_ptr[b]));
                                }
                                if (!first_out) oss << ',';
                                first_out = false;
                                oss << "[" << t << ",\"" << bits << "\"]";
                            }
                        } while (trvs->ffrGotoNextVC() == FSDB_RC_SUCCESS);
                    }
                    trvs->ffrFree();
                }
                oss << "]}";
            }
            oss << "]}";
            emit_json(oss.str());
            continue;
        }

        emit_error("unknown op: " + op);
    }

    if (fsdb_obj) {
        fsdb_obj->ffrClose();
    }
    return 0;
}
