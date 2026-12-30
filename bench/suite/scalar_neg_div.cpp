#include <cstdint>
#include <iostream>

int main() {
    int64_t s = 0;
    for (int64_t i = 0; i < 30000000; ++i) {
        int64_t x = 0 - i;
        s += x / 7 + x % 7;
    }
    std::cout << s << "\n";
}
