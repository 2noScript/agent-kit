# Plan Agent Kit — Một session cho nhiều provider và model

## Mục tiêu

Client chat qua Agent Kit và chỉ lưu một `sessionId` cho cả cuộc trò chuyện. Lượt đầu, client gửi câu hỏi, provider và model mà chưa có ID. Agent Kit trả câu trả lời và `sessionId`. Từ lượt sau, client gửi lại cùng ID đó để tiếp tục, kể cả khi chọn model khác hoặc chuyển sang provider khác.

Phạm vi gồm **Codex, OpenCode và Antigravity**, đối chiếu từ commit `22a2bde`. Custom HTTP nằm ngoài phạm vi. Tài liệu này mô tả kiến trúc đích. Hành vi hiện tại của SDK vẫn dùng ID phiên CLI làm `sessionId`.

## Ba lớp và trách nhiệm

| Lớp | Trách nhiệm |
| --- | --- |
| **Client** | Gửi câu hỏi và chọn provider, model, effort nếu cần. Lưu `sessionId` do Agent Kit trả về và gửi lại ở các lượt sau. |
| **Agent Kit CLI (Rust)** | Cấp `sessionId` chung, lưu lịch sử, quản lý phiên và profile của từng provider, chọn ngữ cảnh cần bổ sung, rồi gọi đúng adapter. |
| **Provider CLI** | Tạo hoặc tiếp tục phiên của chính nó, chạy model được chọn và trả kết quả. Mỗi CLI có định dạng ID và cách resume riêng. |

### Sơ đồ ba lớp

```mermaid
flowchart TD
    C["Client bất kỳ ngôn ngữ<br/>Giữ sessionId S1"] -->|"JSON: S1 + provider + model + câu hỏi"| K["Binary agkit (Rust)<br/>Chọn phiên và ngữ cảnh"]
    K -->|"Kết quả hoặc sự kiện + S1"| C
    K --- H["Lịch sử chung của S1<br/>và mốc đã đọc của từng provider"]
    K -->|"ID phiên riêng C1"| D["Codex CLI"]
    K -->|"ID phiên riêng O1"| O["OpenCode CLI"]
    K -->|"ID phiên riêng A1"| A["Antigravity CLI"]
```

Các ID `C1`, `O1` và `A1` được lưu khi lượt đầu với từng provider thành công.

### Một phần triển khai Rust, nhiều client gọi CLI

- **Rust là nơi triển khai duy nhất cho luồng chat mới.** Mã Rust sở hữu phiên chung, lịch sử, mốc đã đọc, phần ngữ cảnh gửi bù, adapter của từng provider và chuẩn hóa lỗi.
- **Sản phẩm build là binary `agkit`** cho từng hệ điều hành và kiến trúc CPU hỗ trợ, ví dụ `agkit.exe` trên Windows. Đây là CLI mà app gọi. Bên dưới, binary này mới gọi `codex`, `opencode` hoặc `agy`.
- **TypeScript, Python và các ngôn ngữ khác dùng cùng CLI.** Lớp gọi chỉ tìm executable, gửi request, đọc kết quả hoặc sự kiện và xử lý thoát/hủy tiến trình. Không triển khai lại logic chọn phiên, ghép lịch sử hay adapter provider. Đợt đầu chỉ cần mã Rust và binary; wrapper cho từng ngôn ngữ có thể bổ sung sau.
- **Các lần gọi lại dùng cùng kho dữ liệu của Agent Kit.** Tiến trình CLI có thể kết thúc giữa hai lượt. Khi được gọi lại với cùng cấu hình lưu trữ và `sessionId`, binary đọc phiên đã lưu và tiếp tục.

### Cấu trúc code đích ở gốc repo

Bản CLI mới là một crate Rust ở gốc repo `agent-kit/`. `Cargo.toml` ở gốc khai báo binary `agkit` với điểm vào `src/main.rs`. Code của CLI mới nằm dưới `src/`. Client ở ngôn ngữ khác gọi binary `agkit`.

```text
agent-kit/
├── Cargo.toml                          # Crate Rust, khai báo binary agkit
├── src/
│   ├── main.rs                         # Điểm vào, chạy lệnh, mã thoát
│   ├── cli.rs                          # Cờ -h, --version và các lệnh con
│   ├── protocol.rs                     # JSON request, kết quả và sự kiện
│   ├── chat.rs                         # Điều phối phiên, resume, gửi bù lịch sử
│   ├── storage/
│   │   ├── mod.rs                      # Mở SQLite và chạy migration
│   │   └── sessions.rs                 # Đọc, ghi phiên và lịch sử
│   └── providers/
│       ├── mod.rs                      # Registry và hợp đồng provider
│       └── adapters/                   # Codex, OpenCode, Antigravity
├── migrations/
│   └── 001_create_session_tables.sql
├── tests/
│   ├── agkit_cli.rs                    # Kiểm thử binary qua stdin/stdout
│   └── fixtures/                       # CLI provider giả lập
└── docs/
    └── cli-session-resume-plan.md
```

Luồng gọi là `main.rs` → `cli.rs` → `chat.rs`. `protocol.rs` xử lý dữ liệu qua stdin/stdout; `chat.rs` điều phối giữa SQLite và adapter. Sau khi chuyển cấu trúc, build từ gốc repo bằng `cargo build --release --bin agkit`.

**Chuyển từ cấu trúc hiện tại.** Di chuyển và tái sử dụng lõi Rust, adapter, catalog và test từ `packages/rust/`. Khi chuyển crate lên gốc, cập nhật workspace member trong `un-browser/Cargo.toml` từ `agent-kit/packages/rust` thành `agent-kit`, và sửa dependency path trong `un-browser/packages-rs/agent/Cargo.toml` thành `../../agent-kit` nếu tích hợp đó vẫn gọi thư viện Rust. Có thể giữ `src/lib.rs` ở gốc trong giai đoạn chuyển đổi để tương thích. Rà lại script đồng bộ catalog và các đường dẫn fixture sau khi di chuyển file.

### Giao diện lệnh chuẩn của `agkit`

Tên repo là `agent-kit`. `agkit` là CLI độc lập để chạy trực tiếp từ terminal và để app gọi như một tiến trình con. Trợ giúp và phiên bản chạy được ngay cả khi chưa cài hoặc đăng nhập provider.

| Lệnh | Hành vi |
| --- | --- |
| `agkit -h` hoặc `agkit --help` | Hiện cú pháp, cờ chung và danh sách lệnh con. |
| `agkit --version` | In phiên bản binary Agent Kit. |
| `agkit chat -h` hoặc `agkit chat --help` | Hiện cú pháp và tùy chọn của lệnh chat. |
| `agkit chat ...` | Chạy một lượt mới hoặc tiếp tục lượt chat bằng `sessionId`. |

Lệnh và cờ không hợp lệ trả mã thoát khác 0, đưa thông báo chẩn đoán qua stderr và không khởi chạy provider. `--help` và `--version` trả mã thoát 0. Các lệnh con quản lý provider, model hoặc phiên sẽ được chốt khi thiết kế từng tính năng.

**Khi app gọi CLI:** client khởi chạy `agkit chat` và gửi JSON qua stdin. Lệnh chat ghi kết quả và sự kiện máy đọc được qua stdout, chẳng hạn JSONL cho streaming. Log chẩn đoán đi qua stderr để không lẫn vào dữ liệu. Giao thức v1 đọc một đối tượng JSON đến EOF và trả JSONL. Sự kiện `answer_delta` chứa câu trả lời tích lũy, `completed` chứa `sessionId` và câu trả lời cuối, còn `failed` chứa mã và thông báo. Mã thoát là 0 khi thành công, 1 khi lượt lỗi, 2 cho lỗi cú pháp lệnh và 130 khi hủy.

**Đánh đổi.** Một bản triển khai giúp mọi client có cùng hành vi và chỉ phải sửa hoặc test logic phiên ở một nơi. So với SDK chạy trong cùng tiến trình, cách này thêm chi phí khởi chạy và yêu cầu phân phối binary phù hợp. App cần quản lý việc tìm binary, cập nhật phiên bản và xử lý lỗi/hủy tiến trình.

### Quy ước ID khi viết code

| Ý nghĩa | JSON giữa client và CLI, hoặc tên quy ước | Tên trong Rust | Nơi tạo và sử dụng |
| --- | --- | --- | --- |
| Phiên chung của Agent Kit | `sessionId` | `session_id` | Agent Kit cấp, client lưu và gửi lại. Giữ nguyên khi đổi provider hoặc model. |
| Phiên gốc của CLI | `providerSessionId` | `provider_session_id` | CLI cấp, Agent Kit lưu và truyền lại cho đúng provider. Mỗi bản ghi được tra theo `(sessionId, providerId)`. |
| Một lượt xử lý | `turnId` | `turn_id` | Agent Kit có thể tạo để theo dõi kết quả, lỗi hoặc hủy của từng lượt. API chat có phiên chung không yêu cầu client gửi hay nhận trường này. |
| Thứ tự lượt | `sequence` | `sequence` | Agent Kit dùng để sắp xếp lịch sử. `lastCompletedSequence` là mốc lịch sử từng provider đã thấy. |

**Ranh giới API.** `sessionId` là ID duy nhất để client xác định và tiếp tục cuộc trò chuyện, ví dụ `S1`. Từ request, Agent Kit tra cặp `(S1, "codex")` để tìm `providerSessionId`, ví dụ `C1`. Chỉ adapter Codex nhận `C1` và chuyển nó thành tham số resume. Adapter OpenCode và Antigravity lấy ID từ bản ghi của chính provider đang gọi.

**Ranh giới lưu trữ.** Bản ghi phiên CLI có `session_id` làm khóa tham chiếu tới phiên chung, `provider_id` để chọn adapter và `provider_session_id` để resume. Khóa duy nhất là `(session_id, provider_id)`. Ví dụ:

```text
session_id  provider_id  provider_session_id  last_completed_sequence
S1          codex        C1                   3
S1          opencode     O1                   2
```

**Tên trường của CLI.** Codex trả `thread_id`, OpenCode trả `sessionID`, Antigravity trả `conversation_id`. Adapter chuẩn hóa các trường đó thành `providerSessionId` trong Agent Kit. Khi lưu hoặc resume, giữ nguyên giá trị do CLI cấp.

**Tương thích với SDK hiện tại.** Hiện các entry point CLI cũ gọi ID gốc của provider là `sessionId`. Khi thêm API phiên chung, giữ hai hợp đồng tách biệt cho đến khi chốt cách chuyển đổi. ID chung chưa biết phải báo lỗi. Adapter chỉ nhận ID provider sau khi Agent Kit tra được ánh xạ.

## 1. Hợp đồng với client

Ví dụ minh họa cấu trúc request và kết quả trên giao thức JSON của CLI. Rust định nghĩa và kiểm tra hợp đồng này. Cú pháp kiểu dưới đây chỉ để mô tả dữ liệu mà mọi client gửi và nhận.

```ts
type ChatRequest = {
  sessionId?: string
  providerId: 'codex' | 'opencode' | 'antigravity'
  model?: string
  effort?: string
  prompt: string
}

type ChatResult = {
  sessionId: string
  answer: string
}
```

- **Lượt đầu hoặc chat mới:** client bỏ trống `sessionId`. Agent Kit cấp ID mới và trả lại ID đó trong kết quả thành công. Đường streaming cũng trả cùng ID trong sự kiện hoàn tất.
- **Lượt tiếp theo:** client truyền lại `sessionId`. Có thể chọn provider, model và effort theo từng lượt. Kết quả vẫn trả cùng `sessionId`.
- **ID nội bộ:** Agent Kit giữ `turnId` và `providerSessionId` ở bên trong. Request và response công khai chỉ dùng `sessionId` để nhận diện cuộc trò chuyện.
- **Lịch sử:** Agent Kit lưu và chọn ngữ cảnh. Client chỉ gửi câu hỏi mới cho luồng chat thông thường.

## 2. Cách Agent Kit quản lý phiên

Mỗi `sessionId` công khai trỏ tới một cuộc trò chuyện trong Agent Kit. Agent Kit giữ hai phần dữ liệu:

1. **Lịch sử chung** theo `sessionId`. Mỗi lượt lưu thứ tự `sequence`, provider, model, câu hỏi, câu trả lời, thời gian và trạng thái. `sequence` dùng để sắp xếp và chọn lịch sử kể cả khi timestamp trùng nhau.
2. **Phiên CLI riêng** theo cặp `sessionId + providerId`. Mỗi bản ghi có ID gốc của CLI, tham chiếu profile CLI và mốc `lastCompletedSequence`. Model không nằm trong khóa phiên. Đổi model trong cùng provider vẫn dùng ID CLI đã lưu.

Agent Kit giữ dữ liệu cần thiết để tiếp tục phiên sau khi đóng và mở lại app hoặc tiến trình. Profile phải còn truy cập được ở lượt kế tiếp. Cấu hình MCP và quyền công cụ của từng lượt có vòng đời riêng. Khi dùng công cụ chỉnh video, timeline và revision hiện tại vẫn được đọc qua công cụ Editor. Lịch sử chat giữ các quyết định hội thoại.

### Kho dữ liệu SQLite

`agkit` lưu phiên và lịch sử trong file `agkit.sqlite3` theo tài khoản hệ điều hành. Rust mở và quản lý file. Client gọi CLI và lưu `sessionId`.

| Hệ điều hành | Đường dẫn SQLite mặc định |
| --- | --- |
| macOS | `~/Library/Application Support/agkit/agkit.sqlite3` |
| Windows | `%LOCALAPPDATA%\agkit\agkit.sqlite3` |
| Linux | `$XDG_DATA_HOME/agkit/agkit.sqlite3` hoặc `~/.local/share/agkit/agkit.sqlite3` khi chưa đặt `XDG_DATA_HOME` |

App có thể chỉ định `agkit --data-dir <thư-mục> chat` để dùng kho riêng cho app hoặc tài khoản. Mọi lần gọi của cùng một phiên dùng cùng đường dẫn. Kho chứa thêm file WAL tạm, khóa phiên và thư mục làm việc. Trên macOS và Linux, thư mục mới có quyền tối đa `0700`, còn file SQLite và khóa mới có quyền tối đa `0600`. Trên Windows, file và thư mục kế thừa quyền truy cập từ thư mục chứa. Profile và thông tin đăng nhập vẫn do CLI provider quản lý. SQLite lưu `profile_key` để xác định profile đã dùng.

**Thư viện Rust.** Dùng `rusqlite` với feature `bundled` để build kèm SQLite. Với workspace hiện tại, chọn `rusqlite 0.37` vì dùng `libsqlite3-sys 0.35`, cùng phiên bản với workspace `un-browser`. Khi triển khai, kiểm tra Cargo resolve cùng một phiên bản `libsqlite3-sys`. [Tài liệu rusqlite](https://github.com/rusqlite/rusqlite#using-bundled) · [Quy tắc Cargo khi liên kết thư viện native](https://doc.rust-lang.org/cargo/reference/resolver.html#links)

#### Schema v1

| Bảng | Khóa | Vai trò |
| --- | --- | --- |
| `sessions` | `session_id` | Phiên chung mà client nhận, ví dụ `S1`. Giữ bộ đếm để cấp thứ tự lượt. |
| `provider_sessions` | `(session_id, provider_id)` | ID CLI gốc, profile và mốc ngữ cảnh của từng provider. Model được chọn theo lượt. |
| `turns` | `(session_id, sequence)` | Câu hỏi, câu trả lời, provider, model và trạng thái từng lượt. `turn_id` là ID nội bộ duy nhất. |

```sql
CREATE TABLE sessions (
    session_id   TEXT PRIMARY KEY NOT NULL,
    next_sequence INTEGER NOT NULL DEFAULT 1 CHECK (next_sequence >= 1),
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

CREATE TABLE provider_sessions (
    session_id              TEXT NOT NULL REFERENCES sessions(session_id) ON DELETE CASCADE,
    provider_id             TEXT NOT NULL,
    provider_session_id     TEXT NOT NULL,
    profile_key             TEXT NOT NULL,
    last_completed_sequence INTEGER NOT NULL CHECK (last_completed_sequence >= 1),
    updated_at_ms           INTEGER NOT NULL,
    PRIMARY KEY (session_id, provider_id)
);

CREATE TABLE turns (
    session_id     TEXT NOT NULL REFERENCES sessions(session_id) ON DELETE CASCADE,
    sequence       INTEGER NOT NULL CHECK (sequence >= 1),
    turn_id        TEXT NOT NULL UNIQUE,
    provider_id    TEXT NOT NULL,
    model_id       TEXT,
    effort         TEXT,
    prompt         TEXT NOT NULL,
    answer         TEXT,
    status         TEXT NOT NULL CHECK (status IN ('running', 'completed', 'failed', 'cancelled', 'interrupted')),
    error_code     TEXT,
    error_message  TEXT,
    started_at_ms  INTEGER NOT NULL,
    finished_at_ms INTEGER,
    PRIMARY KEY (session_id, sequence)
);
```

Thời gian lưu theo Unix epoch tính bằng mili giây. Khi gửi bù, đọc `turns` theo `session_id`, `status = 'completed'` và khoảng `last_completed_sequence < sequence < sequence của lượt mới`, sắp tăng dần theo `sequence`.

#### Migration và giao dịch

1. Đặt file migration SQL trong phần Rust. Dùng `PRAGMA user_version` để theo dõi phiên bản schema và chạy migration theo thứ tự trong giao dịch.
2. Bật `foreign_keys` trên mỗi kết nối. Dùng WAL cho file SQLite cục bộ và cấu hình `busy_timeout` để xử lý tranh chấp ghi ngắn. WAL vẫn chỉ cho một writer tại một thời điểm. [Tài liệu WAL](https://www.sqlite.org/wal.html) · [Tài liệu SQLite PRAGMA](https://www.sqlite.org/pragma.html)
3. Trong giao dịch ngắn lúc bắt đầu lượt, cấp `sequence` từ `sessions.next_sequence` và tạo bản ghi `running`. Kết thúc giao dịch trước khi gọi và chờ CLI trả stream. Rust giữ khóa file độc quyền theo `sessionId` trong suốt lượt, tách khỏi khóa ghi SQLite. Tiến trình khác chờ tối đa 30 giây rồi nhận `session_busy`. Khi giữ được khóa sau một lần tiến trình cũ bị ngắt, đánh dấu lượt còn `running` là `interrupted` và tiếp tục từ lịch sử đã commit.
4. Khi thành công, ghi câu trả lời và trạng thái `completed`, lưu hoặc xác nhận `provider_session_id`, cập nhật `last_completed_sequence` và thời gian phiên trong cùng một giao dịch. Chỉ phát kết quả hoàn tất sau khi commit. Nếu lỗi, hủy hoặc gián đoạn, cập nhật trạng thái lượt và giữ nguyên ánh xạ cùng mốc trước đó.

### Mở phiên, đổi model và đổi provider

1. Agent Kit tra cuộc trò chuyện theo `sessionId` và tìm bản ghi của provider được chọn.
2. **Provider chưa có phiên:** tạo phiên CLI mới, gửi câu hỏi mới cùng phần lịch sử chung mà provider cần thấy. Khi lượt thành công, lưu ID CLI thật và mốc đã xử lý.
3. **Provider đã có phiên:** resume đúng ID CLI đã lưu và truyền model, effort của lượt mới riêng. Nếu có lượt hoàn thành sau mốc của provider, gửi bù các lượt đó theo thứ tự. Nếu đã có đủ ngữ cảnh, chỉ gửi câu hỏi mới.
4. **Lịch sử dài:** v1 trả `context_too_large` trước khi gọi CLI nếu phần lịch sử cần gửi vượt giới hạn. Có thể bổ sung tóm tắt phần cũ ở phiên bản sau, có mốc `sequence` để biết đoạn nào đã được bao phủ.
5. Adapter đóng gói ngữ cảnh và câu hỏi mới có ranh giới rõ ràng, giữ thứ tự và vai trò của tin nhắn. Câu hỏi mới xuất hiện đúng một lần trong một lượt gọi CLI. Toàn bộ phần lịch sử chuyển giao là dữ liệu tham khảo.

| Lượt | Provider và model | `sessionId` client gửi | CLI mà Agent Kit gọi | Ngữ cảnh bổ sung |
| --- | --- | --- | --- | --- |
| 1 | Codex / A | Trống | Tạo `C1`, Agent Kit trả `S1` | Trống |
| 2 | OpenCode / X | `S1` | Tạo `O1` | Lượt 1 |
| 3 | Codex / B | `S1` | Resume `C1` với model B | Lượt 2 |
| 4 | OpenCode / Y | `S1` | Resume `O1` với model Y | Lượt 3 |
| 5 | OpenCode / Y | `S1` | Resume `O1` | Trống |

### Sơ đồ đổi provider rồi quay lại

```mermaid
sequenceDiagram
    participant C as Client
    participant K as agkit CLI (Rust)
    participant D as Codex CLI
    participant O as OpenCode CLI

    Note over C,O: Lượt 1 · Bắt đầu với Codex model A
    C->>K: Câu hỏi 1, chưa có sessionId
    K->>D: Mở phiên với model A
    D-->>K: Câu trả lời 1 + ID phiên C1
    Note over K: Lưu lượt 1 vào S1, gắn Codex với C1
    K-->>C: Câu trả lời 1 + sessionId S1

    Note over C,O: Lượt 2 · Đổi sang OpenCode model X
    C->>K: Câu hỏi 2 + sessionId S1
    K->>O: Mở phiên với model X, kèm lịch sử lượt 1
    O-->>K: Câu trả lời 2 + ID phiên O1
    Note over K: Lưu lượt 2 vào S1, gắn OpenCode với O1
    K-->>C: Câu trả lời 2 + sessionId S1

    Note over C,O: Lượt 3 · Quay lại Codex và đổi sang model B
    C->>K: Câu hỏi 3 + sessionId S1
    K->>D: Resume C1 với model B, gửi bù lượt 2
    D-->>K: Câu trả lời 3 trong C1
    Note over K: Lưu lượt 3, cập nhật mốc Codex đến lượt 3
    K-->>C: Câu trả lời 3 + sessionId S1
```

## 3. ID và kết quả ở từng adapter

| Provider | ID do CLI trả | Khi resume |
| --- | --- | --- |
| Codex | `thread_id` | `codex exec resume <providerSessionId>` |
| OpenCode | `sessionID` | `opencode run --session <providerSessionId>` |
| Antigravity | `conversation_id` | `agy --conversation <providerSessionId>` |

- Agent Kit chỉ gắn ID CLI mới khi lượt đầu với provider đó hoàn tất thành công. Sự kiện bắt đầu từ CLI có thể đến sớm hơn nhưng chưa đủ để chốt phiên.
- Nếu CLI không lặp lại ID ở lượt resume, adapter chỉ xác nhận thành công khi có đủ bằng chứng rằng đúng phiên đã được tiếp tục. Nếu CLI trả ID khác hoặc báo mất phiên, trả lỗi và giữ bản ghi cũ.
- Agent Kit ghi câu trả lời, ID phiên mới nếu có và mốc lịch sử trong cùng một giao dịch. Lượt lỗi, hủy hoặc gián đoạn không tiến mốc. Không tự gọi CLI lần thứ hai sau lỗi để tránh thực hiện trùng thao tác.
- Nếu client truyền ID Agent Kit chưa biết, trả lỗi. Client bỏ ID khi muốn bắt đầu chat mới.

Các mã lỗi dự kiến cần phân biệt gồm ID chung chưa biết, thiếu ID thật của CLI, phiên CLI không tồn tại, CLI trả sai ID và provider không hỗ trợ resume. Lỗi model, xác thực, mạng hoặc hủy giữ mã tương ứng.

## 4. Quyết định cho v1

- SQLite nằm trong thư mục dữ liệu theo người dùng. App có thể chọn kho riêng bằng `--data-dir`.
- Rust định nghĩa và thực thi giao thức JSONL. Tích hợp đang gọi trực tiếp qua SDK có thể áp dụng ví dụ trong README khi chuyển sang CLI.
- Mỗi phiên chạy một lượt tại một thời điểm. Lịch sử được lưu theo lượt. Giới hạn gửi bù của v1 được trình bày ở phần mở phiên và đổi provider.

## 5. Checklist triển khai theo thứ tự

**Trạng thái ở checkout Agent Kit.** Đã triển khai CLI Rust, SQLite và giữ ngữ cảnh qua ba provider. Bộ test Rust có 47 bài đã qua, gồm kiểm tra quyền file SQLite và giới hạn gửi bù. Binary macOS đã chạy với CLI thật qua chuỗi Codex → OpenCode → Antigravity → Codex. Ba việc còn mở là tích hợp `un-browser`, tóm tắt lịch sử dài và kiểm thử bản build Windows/Linux.

### A. Chốt hợp đồng và dựng CLI

- [x] Chốt định dạng JSON đầu vào, các sự kiện đầu ra, lỗi và mã thoát của `agkit chat`, gồm sự kiện hoàn tất chứa `sessionId`.
- [x] Chuyển crate Rust lên gốc Agent Kit và cập nhật script trong repo Agent Kit.
- [ ] Cập nhật đường dẫn dependency và con trỏ submodule trong `un-browser` khi chuyển sang bản này.
- [x] Khai báo binary Rust `agkit` ở gốc với `-h`, `--help`, `--version` và trợ giúp riêng cho lệnh `chat`.
- [x] Nối lệnh `chat` với lõi Rust. Đọc request từ stdin, ghi dữ liệu máy đọc được ra stdout và log ra stderr.

### B. Lưu phiên và lịch sử

- [x] Thêm `rusqlite` với `bundled`, kiểm tra tương thích `libsqlite3-sys` và tạo migration SQLite cho `sessions`, `provider_sessions`, `turns`.
- [x] Mở đúng kho dữ liệu từ cấu hình CLI. Cấp thứ tự lượt, lưu ánh xạ phiên theo provider và truy vấn lịch sử gửi bù bằng SQLite.
- [x] Tạo `sessionId` chung ở lượt đầu. Lần gọi sau phải đọc lại được phiên sau khi tiến trình cũ đã thoát.
- [x] Ghi câu trả lời, ánh xạ phiên và mốc trong cùng giao dịch khi lượt thành công. Lượt lỗi hoặc hủy không tăng mốc.

### C. Gọi các provider

- [x] Codex: đọc `thread_id`, tiếp tục qua `codex exec resume` và truyền model của lượt.
- [x] OpenCode: đọc `sessionID`, tiếp tục qua `--session` và truyền model của lượt.
- [x] Antigravity: đọc `conversation_id`, tiếp tục qua `--conversation` và truyền model của lượt.
- [x] Chuẩn hóa lỗi ID lạ, thiếu ID, sai ID, phiên CLI đã mất và lỗi từ provider. Kiểm tra lượt thất bại không tự chạy lại.

### D. Gửi bù ngữ cảnh và xử lý lượt đồng thời

- [x] Khi provider chưa có phiên, tạo phiên CLI và gửi phần lịch sử chung cần thiết kèm câu hỏi mới.
- [x] Khi provider đã có phiên, tiếp tục đúng ID cũ và gửi các lượt hoàn thành sau `lastCompletedSequence`. Đổi model trong cùng provider giữ ID CLI cũ.
- [x] Chốt và triển khai cách xử lý request cùng `sessionId` khi một lượt còn chạy. Tính phần gửi bù từ trạng thái đã lưu trước khi bắt đầu lượt kế tiếp.
- [x] Áp dụng giới hạn gửi bù và trả `context_too_large` khi vượt giới hạn.
- [ ] Bổ sung tóm tắt lịch sử dài và theo dõi mốc tóm tắt.

### E. Kiểm thử và tích hợp

- [x] Chạy test Rust với fixture CLI cho tạo phiên, resume, đổi model, nhảy qua nhiều provider, lỗi và hủy.
- [x] Thử binary với CLI thật. Kiểm tra một chuỗi đổi provider và mở lại tiến trình `agkit` giữa các lượt.
- [x] Build binary macOS và gọi từ Python, Node.js qua cùng giao thức stdin/stdout.
- [ ] Build và kiểm tra binary Windows và Linux khi chọn nền tảng phát hành.
- [x] Viết ví dụ cho client mới và hướng dẫn chuyển từ SDK cũ sang `agkit`. Phần giữ phiên và điều phối provider vẫn nằm trong Rust.

## 6. Tiêu chí kiểm tra

- Kiểm tra `-h`, `--help`, `--version`, trợ giúp từng lệnh con và lỗi sai cú pháp. Các thao tác này không cần provider đã cài. Kiểm tra stdout ở chế độ JSON chỉ chứa dữ liệu máy đọc được.
- Build và chạy binary `agkit`. Hai client dùng hai ngôn ngữ khác nhau gửi cùng kiểu request và đọc cùng kiểu kết quả từ binary. Sau khi tiến trình CLI thoát, lần gọi mới với cùng `sessionId` vẫn tiếp tục được phiên.
- Chạy migration trên kho SQLite trống. Kiểm tra khóa phiên, thứ tự lượt và khôi phục phiên khi mở lại cùng file.
- Lượt đầu không gửi ID. Lượt sau chỉ gửi lại một `sessionId` công khai và tiếp tục đúng phiên CLI.
- Đổi giữa hai model khác nhau trong mỗi provider vẫn giữ nguyên ID CLI. Test riêng trường hợp đổi effort.
- Chuỗi Codex → OpenCode → Codex → OpenCode giữ nguyên ID công khai. Mỗi lần quay lại vẫn dùng đúng ID CLI và chỉ gửi bù lượt provider chưa thấy.
- Phân biệt các trường hợp mất phiên, sai ID, lỗi model và hủy. Xác nhận các lỗi không đổi ánh xạ, không tiến mốc và không chạy lại CLI.
- Kiểm tra lịch sử dài, thứ tự tin nhắn và nội dung lịch sử có ranh giới rõ với câu hỏi mới.
- Dùng fixture để xác nhận lệnh và sự kiện của từng CLI. Thử lại bằng CLI thật trên cùng profile, gồm đóng và mở lại app. Chỉ xác nhận đổi hai model thật khi tài khoản có hai model khả dụng.

## Điểm đối chiếu trong code hiện tại

- [`src/cli.rs`](../src/cli.rs) và [`src/protocol.rs`](../src/protocol.rs) khai báo lệnh và giao thức JSONL.
- [`src/chat.rs`](../src/chat.rs) điều phối lượt, tiếp tục phiên CLI và gửi bù ngữ cảnh.
- [`src/storage/`](../src/storage/) lưu SQLite, khóa phiên và đọc lịch sử.
- [`src/providers/adapters/`](../src/providers/adapters/) chứa adapter cho từng CLI.
- [`tests/agkit_cli.rs`](../tests/agkit_cli.rs) kiểm tra giao thức, chuyển provider và lỗi qua binary.
