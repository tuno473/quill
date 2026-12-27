#include <iostream>
#include <memory>
#include <string>
#include <vector>

int main() {
    std::vector<std::shared_ptr<std::string>> a;
    std::string tmp;
    for (int i = 0; i < 4; ++i) tmp += "abcdefghij";
    auto base = std::make_shared<std::string>(tmp);
    for (int i = 0; i < 3000000; ++i) {
        if (a.size() >= 8) a.pop_back();
        else a.push_back(base);
    }
    std::cout << a.size() << "\n";
}
