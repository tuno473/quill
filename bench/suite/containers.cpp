#include <cstdint>
#include <iostream>
#include <string>
#include <unordered_map>
#include <vector>

struct P { int64_t x, y; };
struct E {
    int tag;
    int64_t a;
    std::string s;
};

int main() {
    std::vector<int64_t> arr;
    std::unordered_map<int64_t, int64_t> m;
    std::string s;
    int64_t acc = 0;
    P p{1, 2};
    for (int64_t i = 0; i < 2000000; ++i) {
        arr.push_back(i);
        if (arr.size() > 16) { acc += arr.back(); arr.pop_back(); }
        m[i % 1000] = i;
        auto it = m.find(i % 1000);
        if (it != m.end()) acc += it->second;
        if (i % 10 == 0) {
            s += "x";
            if (s.size() > 64) s.clear();
        }
        p.x += 1;
        E e{0, i, {}};
        acc += (e.tag == 0) ? (e.a % 3) : 0;
    }
    std::cout << acc << " " << s.size() << " " << arr.size() << " " << m.size() << " " << p.x << "\n";
}
