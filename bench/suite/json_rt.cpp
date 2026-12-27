#include <cstdint>
#include <cstdlib>
#include <iostream>
#include <string>
#include <string_view>
#include <unordered_map>
#include <variant>
#include <vector>

struct JVal {
    using Arr = std::vector<JVal>;
    using Obj = std::unordered_map<std::string, JVal>;
    std::variant<std::nullptr_t, bool, int64_t, std::string, Arr, Obj> v;
};

static void skip_ws(const char*& p) {
    while (*p == ' ' || *p == '\n' || *p == '\r' || *p == '\t') ++p;
}

static std::string parse_str(const char*& p) {
    if (*p != '"') std::abort();
    ++p;
    const char* st = p;
    while (*p && *p != '"') {
        if (*p == '\\') ++p;
        ++p;
    }
    std::string s(st, static_cast<size_t>(p - st));
    if (*p == '"') ++p;
    return s;
}

static JVal parse_val(const char*& p) {
    skip_ws(p);
    if (*p == '"') return JVal{parse_str(p)};
    if (*p == '{') {
        ++p;
        JVal::Obj o;
        skip_ws(p);
        if (*p == '}') { ++p; return JVal{std::move(o)}; }
        for (;;) {
            skip_ws(p);
            std::string k = parse_str(p);
            skip_ws(p);
            if (*p != ':') std::abort();
            ++p;
            JVal val = parse_val(p);
            o.emplace(std::move(k), std::move(val));
            skip_ws(p);
            if (*p == ',') { ++p; continue; }
            if (*p == '}') { ++p; return JVal{std::move(o)}; }
            std::abort();
        }
    }
    if (*p == '[') {
        ++p;
        JVal::Arr a;
        skip_ws(p);
        if (*p == ']') { ++p; return JVal{std::move(a)}; }
        for (;;) {
            a.push_back(parse_val(p));
            skip_ws(p);
            if (*p == ',') { ++p; continue; }
            if (*p == ']') { ++p; return JVal{std::move(a)}; }
            std::abort();
        }
    }
    std::string_view sv(p);
    if (sv.starts_with("true")) { p += 4; return JVal{true}; }
    if (sv.starts_with("false")) { p += 5; return JVal{false}; }
    if (sv.starts_with("null")) { p += 4; return JVal{nullptr}; }
    char* end = nullptr;
    int64_t iv = std::strtoll(p, &end, 10);
    if (end == p) std::abort();
    p = end;
    return JVal{iv};
}

static void jser(std::string& out, const JVal& j) {
    if (std::holds_alternative<std::nullptr_t>(j.v)) {
        out += "null";
    } else if (const auto* b = std::get_if<bool>(&j.v)) {
        out += *b ? "true" : "false";
    } else if (const auto* iv = std::get_if<int64_t>(&j.v)) {
        out += std::to_string(*iv);
    } else if (const auto* s = std::get_if<std::string>(&j.v)) {
        out.push_back('"');
        out += *s;
        out.push_back('"');
    } else if (const auto* a = std::get_if<JVal::Arr>(&j.v)) {
        out.push_back('[');
        for (size_t i = 0; i < a->size(); ++i) {
            if (i) out.push_back(',');
            jser(out, (*a)[i]);
        }
        out.push_back(']');
    } else if (const auto* o = std::get_if<JVal::Obj>(&j.v)) {
        out.push_back('{');
        bool first = true;
        for (const auto& [k, v] : *o) {
            if (!first) out.push_back(',');
            first = false;
            out.push_back('"');
            out += k;
            out += "\":";
            jser(out, v);
        }
        out.push_back('}');
    }
}

int main() {
    const char* doc = R"({"name":"quill","version":1,"items":[1,2,3,4,5],"meta":{"ok":true,"tags":["sys","ai"]}})";
    int64_t total = 0;
    size_t last_len = 0;
    for (int i = 0; i < 10000; ++i) {
        const char* p = doc;
        JVal j = parse_val(p);
        const auto& o = std::get<JVal::Obj>(j.v);
        int64_t ver = std::get<int64_t>(o.at("version").v);
        const auto& items = std::get<JVal::Arr>(o.at("items").v);
        total += ver + static_cast<int64_t>(items.size());
        std::string enc;
        enc.reserve(128);
        jser(enc, j);
        last_len = enc.size();
    }
    std::cout << total << " " << last_len << "\n";
}
