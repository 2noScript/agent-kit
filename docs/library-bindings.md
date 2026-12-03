# Build thư viện Rust, Python và TypeScript

Toàn bộ logic và kiểu dữ liệu công khai được viết bằng Rust. UniFFI đọc metadata từ thư viện Rust để sinh binding Python và TypeScript cho Node.js. CLI `agkit` cũng gọi thư viện này. [UniFFI proc-macros](https://mozilla.github.io/uniffi-rs/latest/proc_macro/index.html) · [UniFFI cho Node.js](https://jhugman.github.io/uniffi-bindgen-react-native/reference/nodejs.html)

| Đầu ra | Người dùng cài | Bên trong gói |
| --- | --- | --- |
| Rust | Crate `agent-kit` qua Cargo | API và logic Rust. Cargo biên dịch cùng ứng dụng. |
| Python | Wheel qua `pip` | Module Python được sinh và thư viện native cho nền tảng tương ứng. [Maturin với UniFFI](https://www.maturin.rs/bindings.html#uniffi) |
| TypeScript | Package qua `npm` | JavaScript, khai báo `.d.ts` được sinh từ TypeScript và thư viện native cho Node.js. [Phân phối thư viện native trên npm](https://jhugman.github.io/uniffi-bindgen-react-native/reference/nodejs.html#lib-package-base-base) |

Hai gói Python và npm có thể dùng cùng một tệp `.dylib`, `.so` hoặc `.dll` trên cùng target. Ứng dụng import thư viện trực tiếp. Máy chạy agent vẫn cần provider CLI gốc và profile đã đăng nhập.

## Cấu trúc thư mục

```text
agent-kit/
├── Cargo.toml                        # Crate gốc, binary agkit và workspace xtask
├── pyproject.toml                    # Metadata wheel và cấu hình Maturin
├── uniffi.toml                       # Ánh xạ JSON sang object Python và TypeScript
├── agkit.sh                          # Launcher CLI trong develop
├── src/
│   ├── lib.rs                        # Export AgentClient, API managed chat và UniFFI
│   ├── main.rs                       # Điểm vào CLI
│   ├── cli.rs                        # Cờ và JSON đầu vào
│   ├── output.rs                     # Text, JSONL và nhập từ terminal
│   ├── protocol.rs                   # Ánh xạ hợp đồng JSON hiện có của CLI
│   ├── bin/
│   │   └── uniffi-bindgen.rs         # Điểm vào Rust cho trình sinh binding Python
│   ├── managed/
│   │   ├── mod.rs                    # ManagedClient và ChatTurn
│   │   ├── types.rs                  # Kiểu chung cho Rust, Python và TypeScript
│   │   ├── chat.rs                   # Thực thi, streaming và hủy lượt chat
│   │   ├── input.rs                  # Câu hỏi và câu trả lời theo requestId
│   │   ├── steering.rs               # Gửi chỉ dẫn trong lượt đang chạy
│   │   ├── sessions.rs               # Quản lý phiên và ánh xạ phiên provider
│   │   └── storage/                  # SQLite, khóa và truy vấn
│   ├── providers/                    # Adapter theo provider
│   └── catalog.json                  # Catalog được nhúng từ đúng một file
├── migrations/                       # Migration SQLite hiện có
├── bindings/
│   └── typescript/
│       ├── package.json              # Metadata và dependency của package npm
│       ├── package-lock.json         # Phiên bản công cụ và runtime được khóa
│       └── tsconfig.json             # Biên dịch mã sinh ra thành JS và .d.ts
├── xtask/
│   ├── Cargo.toml                    # Công cụ build SDK đặt trong workspace
│   └── src/main.rs                   # Gọi công cụ sinh mã, đóng gói và smoke test
├── tests/
│   └── managed_chat.rs               # Kiểm tra API Rust với provider giả lập
├── .github/workflows/
│   ├── release.yml                   # Luồng phát hành CLI hiện có
│   └── sdk.yml                       # Luồng phát hành SDK theo tag
└── target/sdk/                       # Binding, thư viện native và gói được sinh
```

Giữ `agent-kit` là package gốc để các dependency dùng `path` hoặc Git và launcher `agkit.sh` tiếp tục hoạt động. Khi thêm `xtask`, đặt package gốc làm mặc định của workspace. Git lưu mã Rust và cấu hình đóng gói. Các file `.py`, `.ts`, `.js`, `.d.ts` và gói phát hành nằm trong `target/sdk/` hoặc thư mục build tương ứng.

## API chung

| API Rust | Hành vi |
| --- | --- |
| `ManagedClient::open(None)` | Dùng kho dữ liệu mặc định của CLI. Python gọi `ManagedClient()` và TypeScript gọi `new ManagedClient()`. |
| `ManagedClient::request(object).await` | Gọi thao tác và nhận kết quả dưới dạng object theo hợp đồng JSON của CLI. |
| `ManagedClient::chat(object)` | Bắt đầu lượt chat từ object và đọc từng sự kiện JSON qua `read_event` hoặc `readEvent`. |
| `ManagedClient::start_chat(request)` | Bắt đầu lượt và trả về `ChatTurn`. `session_id` có thể dùng lại để tiếp tục phiên. |
| `ChatTurn::next_event().await` | Đọc từng sự kiện theo thứ tự. Sau sự kiện cuối `Completed` hoặc `Failed`, lần đọc tiếp theo trả `None`. |
| `ManagedClient::answer(request_id, answers).await` | Xác thực và nhận câu trả lời cho yêu cầu đang chờ. Kết quả provider tiếp tục xuất hiện trên luồng gốc. |
| `ChatTurn::cancel()` | Yêu cầu hủy lượt. Runtime giải phóng yêu cầu hỏi đáp, tiến trình provider và khóa phiên. |

Các loại request, event, kết quả và lỗi SDK được định nghĩa trong `src/managed/types.rs`. Các adapter và SDK dùng cùng `InputQuestion` và `InputOption` từ `src/providers/input.rs`. Feature `uniffi-bindings` bật sinh binding từ các kiểu Rust này. ID dùng chuỗi và câu trả lời dùng ánh xạ ID câu hỏi sang mảng chuỗi. [Kiểu dữ liệu UniFFI](https://mozilla.github.io/uniffi-rs/latest/proc_macro/index.html)

Rust quản lý runtime Tokio cho I/O, timer và tiến trình provider khi được gọi từ Python hoặc Node.js. `next_event` đọc từng sự kiện bất đồng bộ và trả quyền điều khiển về ứng dụng trong lúc chờ. Mỗi lượt có một bên đọc stream. `answer` đi vào cùng bộ xác thực và lưu trữ mà CLI sử dụng. Thiết kế này cũng cho phép tiến trình CLI thứ hai gửi `chat answer` bằng `requestId` từ luồng JSONL. [UniFFI và runtime Tokio](https://mozilla.github.io/uniffi-rs/next/internals/async-overview.html)

Giữ `AgentClient` hiện tại cho các caller Rust. API managed dùng ID provider theo chuẩn Rust. CLI tiếp tục nhận `agy` và ánh xạ sang `antigravity` ở biên. Tách event sở hữu dữ liệu trong Rust khỏi việc trình bày trên terminal. CLI tiếp tục dùng tên trường JSON, ID phiên và mã lỗi theo [hợp đồng CLI](cli-api.md).

## Checklist triển khai

- [x] **Kiểm chứng công cụ.** Sinh binding Python và Node.js từ cùng thư viện native và kiểm tra luồng async trên macOS arm64. Các phiên bản UniFFI, `ubrn`, `@ubjs/node` và `@ubjs/core` được khóa. [Tương thích async của Node.js](https://jhugman.github.io/uniffi-bindgen-react-native/reference/nodejs.html#async-functions)
- [x] **Dùng chung runtime Rust.** CLI và SDK dùng cùng bộ điều phối chat, lưu phiên, steering và hỏi đáp trong `src/managed/`. Test từ crate Rust kiểm tra sự kiện, trả lời, chống gửi trùng và hủy lượt.
- [x] **Đóng gói Python và npm.** Maturin tạo wheel từ Rust. UBRN và TypeScript tạo JavaScript và `.d.ts`. Gói npm lấy thư viện native từ wheel tương ứng với từng target và chọn bản phù hợp khi được import. [Maturin với UniFFI](https://www.maturin.rs/bindings.html#uniffi) · [Cách sinh binding Node.js](https://jhugman.github.io/uniffi-bindgen-react-native/reference/nodejs.html#generating-bindings)
- [x] **Tự động hóa bằng Rust.** `xtask` điều phối build, staging, kiểm tra phiên bản và smoke test. Phiên bản crate, wheel và npm lấy từ Cargo.
- [x] **Thêm workflow build SDK theo tag.** [Workflow SDK](../.github/workflows/sdk.yml) dùng tag `v*` khớp phiên bản Cargo, build và kiểm thử từng target rồi gom artifact.
- [ ] **Xác nhận ma trận trên GitHub Actions.** Chạy và kiểm tra artifact macOS arm64/x64, Linux arm64/x64 và Windows x64. Kiểm tra tên package và quyền publish trên crates.io, PyPI và npm trước lần phát hành đầu tiên.

## Build trên máy develop

Dùng Rust, Python 3.10 trở lên, Node.js 22 trở lên, npm và Maturin 1.16.0 trong `PATH`. Chạy từ thư mục gốc.

Cargo cấu hình `rlib` cho Rust và `cdylib` cho thư viện native. `pyproject.toml` chọn binding UniFFI và feature `uniffi-cli` để build cả thư viện lẫn trình sinh Python. [Cargo library targets](https://doc.rust-lang.org/stable/cargo/reference/cargo-targets.html#library) · [Tạo runner UniFFI](https://mozilla.github.io/uniffi-rs/latest/tutorial/foreign_language_bindings.html)

```sh
cargo test --locked
cargo test --locked --features uniffi-bindings
cargo run --locked -p xtask -- sdk build
cargo run --locked -p xtask -- sdk smoke
```

| Gói | Vị trí file |
| --- | --- |
| Rust | `target/sdk/crates/*.crate` |
| Python | `target/sdk/wheels/<target>/*.whl` |
| TypeScript | `target/sdk/packages/*.tgz` |

`sdk wheel <target>` chỉ build wheel. `sdk bundle` gom các wheel trong `target/sdk/wheels/` và tạo gói Rust cùng gói npm. Có thể truyền thư mục khác cho `sdk bundle <wheel-dir>`. Mỗi thư mục con mang tên target hoặc `sdk-wheel-<target>` và chứa một wheel.

`sdk build` chạy theo thứ tự sau.

1. Kiểm tra crate Rust và chuẩn bị bản `.crate` qua `cargo package`.
2. Chạy `maturin build --release --locked --out target/sdk/wheels` với cấu hình UniFFI trong `pyproject.toml`.
3. Lấy thư viện native đã được đóng gói trong đúng wheel của target để sinh binding Node.js. Khi wheel Linux có thư viện phụ được công cụ đóng gói kèm, bảo toàn chúng trong gói npm và kiểm chứng bằng cài thử.
4. Chạy lệnh bên dưới với đường dẫn thư viện từ bước 3. Sau đó biên dịch TypeScript được sinh và đóng gói npm.

```sh
ubrn generate napi bindings \
  --library "<cdylib>" \
  --ts-dir target/sdk/npm/src \
  --lib-package-base @2noscript/agent-kit/native/ \
  --no-format
```

`sdk smoke` cài wheel và gói npm trong môi trường tạm. Mỗi SDK kiểm tra API có kiểu dữ liệu và API dùng object, gồm khởi tạo mặc định, trả lời câu hỏi trong lượt chat và đọc lịch sử. Provider giả lập là một binary Rust. Bộ test Rust đối chiếu kết quả SDK và CLI trên cùng kho dữ liệu.

## Cài thử các gói đã build

Ví dụ cho gói `0.1.0` build trên Apple Silicon.

```sh
python -m pip install ./target/sdk/wheels/aarch64-apple-darwin/agent_kit-0.1.0-py3-none-macosx_11_0_arm64.whl
npm install ./target/sdk/packages/2noscript-agent-kit-0.1.0.tgz
```

Python dùng `from agent_kit import ManagedClient`. TypeScript trên Node.js dùng `import { ManagedClient } from "@2noscript/agent-kit"`. Dự án Rust có thể dùng crate hiện tại qua dependency Git hoặc `path`. [Cách khai báo Cargo](rust-library.md#installation)

Khi có tag hợp lệ, workflow SDK gom wheel, gói npm và crate vào artifact `agent-kit-sdk` của GitHub Actions. Việc phát hành lên registry là bước riêng. [Workflow SDK](../.github/workflows/sdk.yml)
