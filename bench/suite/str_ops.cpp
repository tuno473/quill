#include <iostream>
#include <string>
#include <vector>

static std::vector<std::string> split(const std::string& s, char sep) {
    std::vector<std::string> out;
    size_t start = 0;
    for (;;) {
        size_t pos = s.find(sep, start);
        if (pos == std::string::npos) { out.push_back(s.substr(start)); break; }
        out.push_back(s.substr(start, pos - start));
        start = pos + 1;
    }
    return out;
}

static std::string replace_all(const std::string& s, const std::string& from, const std::string& to) {
    std::string out;
    out.reserve(s.size());
    size_t start = 0;
    for (;;) {
        size_t pos = s.find(from, start);
        if (pos == std::string::npos) { out.append(s, start, s.size() - start); break; }
        out.append(s, start, pos - start);
        out.append(to);
        start = pos + from.size();
    }
    return out;
}

int main() {
    std::string s;
    for (int i = 0; i < 20000; ++i) s += "alpha,beta,gamma;";
    auto parts = split(s, ';');
    auto replaced = replace_all(s, "beta", "BETA");
    std::string joined;
    for (size_t i = 0; i < parts.size(); ++i) {
        if (i) joined += ':';
        joined += parts[i];
    }
    std::cout << parts.size() << " " << replaced.size() << " " << joined.size() << "\n";
}
