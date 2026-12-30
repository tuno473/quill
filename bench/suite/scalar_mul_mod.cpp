#include <cstdint>
#include <iostream>

int main() {
    int64_t s = 1;
    for (int64_t i = 0; i < 20000000; ++i) {
        s = (s * 7 + i) % 1000000007;
    }
    std::cout << s << "\n";
}
