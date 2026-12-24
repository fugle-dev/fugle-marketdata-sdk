// REST 範例 - 查詢、錯誤處理與逾時設定
//
// 編譯方式見 bindings/cpp/README.md。執行:
//   export FUGLE_API_KEY='your-api-key'
//   ./rest_example               # 股票，並列出目前的台指期合約
//   ./rest_example <期貨合約>    # 再查該合約的報價，代號取自上面列出的 symbol
//
// 每個方法都回傳伺服器的 JSON 字串，請用慣用的 JSON 函式庫解析。

#include "fugle_marketdata.hpp"

#include <cstdlib>
#include <exception>
#include <iostream>
#include <string>

namespace md = fugle::marketdata;

int main(int argc, char **argv) {
    const char *api_key = std::getenv("FUGLE_API_KEY");
    if (api_key == nullptr || *api_key == '\0') {
        std::cerr << "請設定 FUGLE_API_KEY 環境變數\n";
        return EXIT_FAILURE;
    }

    try {
        // 1. 建立 client，每次查詢最多 10 秒 (不設定時為 30 秒)
        md::RestClient rest({.api_key = api_key}, {.request_timeout_ms = 10000});

        // 2. 股票：選填參數放在最後的 {}，不需要就不寫
        std::cout << "2330 報價:\n" << rest.stock.intraday.quote("2330") << "\n\n";
        std::cout << "2330 最近 5 筆成交:\n" << rest.stock.intraday.trades("2330", {.limit = 5}) << "\n\n";

        // 3. 期貨：合約每月到期，所以先查目前有哪些合約，不要把代號寫死
        std::cout << "目前的台指期合約:\n"
                  << rest.futopt.intraday.tickers("FUTURE", {.product = "TXF", .is_spread = false}) << "\n\n";
        if (argc > 1) {
            std::cout << argv[1] << " 報價:\n" << rest.futopt.intraday.quote(argv[1]) << "\n";
        }
    } catch (const md::errors::RateLimitError &e) {
        // 4. 可以只接某一種錯誤 ...
        auto retry_after = e.info.headers.find("retry-after");
        std::cerr << "查詢太頻繁，請稍後再試"
                  << (retry_after == e.info.headers.end() ? "" : " (秒): " + retry_after->second) << '\n';
        return EXIT_FAILURE;
    } catch (const md::Error &e) {
        // ... 或用基底類別接 SDK 的所有錯誤，錯誤代碼見 docs/errors.md
        std::cerr << "錯誤 " << e.info.code << ": " << e.what() << '\n';
        if (e.info.status) {
            std::cerr << "HTTP " << *e.info.status << ' ' << e.info.body.value_or("") << '\n';
        }
        return EXIT_FAILURE;
    } catch (const std::exception &e) {
        std::cerr << "非預期的錯誤: " << e.what() << '\n';
        return EXIT_FAILURE;
    }
    return EXIT_SUCCESS;
}
