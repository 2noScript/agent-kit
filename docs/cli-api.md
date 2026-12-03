# agkit CLI API

## Quy ước thiết kế lệnh

Áp dụng các quy ước dưới đây khi thêm lệnh hoặc nhóm lệnh vào `agkit`.

```text
agkit [cờ chung] [nhóm] <lệnh> [cờ của lệnh] [đối số]
```

1. Đặt nhóm trước thao tác, ví dụ `agkit providers list`. Lệnh cấp gốc như `chat` bỏ qua phần nhóm.
2. Trong cú pháp và ví dụ, đặt cờ chung như `--data-dir` trước nhóm hoặc lệnh cấp gốc. Đặt cờ riêng sau lệnh và đối số vị trí như prompt ở cuối.
3. Dùng chữ thường cho tên lệnh và cờ mới. Với lệnh và nhóm lệnh nghiệp vụ, khai báo tên ngắn cố định, duy nhất trong cùng cấp. Mỗi cấp vẫn là một đối số riêng, ví dụ `agkit p l` tương ứng với `agkit providers list`.
4. Tên đầy đủ và tên ngắn dùng cùng bộ xử lý, tham số, đầu ra và mã thoát. Cho phép kết hợp tên đầy đủ với tên ngắn, ví dụ `agkit p list` và `agkit providers l`. Hiển thị tên ngắn cạnh tên đầy đủ trong `--help`.
5. Giá trị của cờ giữ nguyên khi viết tắt lệnh. Ví dụ `agkit m l -p codex` vẫn dùng ID provider `codex`.
6. Mỗi lệnh nghiệp vụ in văn bản dễ đọc mặc định. Khi có cờ chung `--json`, stdout chỉ chứa dữ liệu JSON của lệnh. Cả hai chế độ dùng chung phần xử lý và mã thoát.
7. Bảng trên terminal đặt cột ID trước, cột tên ngay sau nếu có, rồi đến các thông tin khác.
8. CLI nhận đầu vào và định dạng kết quả. Agent Kit điều phối các lượt, lưu phiên và chọn adapter. Mỗi adapter sở hữu quy tắc riêng của provider, gồm định dạng ID model, nhận diện profile và kiểm tra resume.
9. `providerId` của `agkit` là tên lệnh CLI gốc. Dùng `agy` cho Antigravity. Agent Kit ánh xạ tên này sang ID adapter hiện có khi mở lại phiên đã lưu.
10. Mỗi lệnh chỉ gọi các thao tác cần cho kết quả của chính nó. Tra danh sách model và tra quota là hai API riêng.
11. Trong JSON, dùng trường `name` cho tên hiển thị của provider và model.

Khi thêm lệnh, cập nhật cú pháp đầy đủ và rút gọn trong tài liệu này. Kiểm tra hai cách gọi cho kết quả tương đương và tên ngắn xuất hiện trong `--help` ở đúng cấp.

## Lệnh

☑ Đã triển khai và kiểm thử. ☐ Đang chờ triển khai hoặc kiểm thử.

| Trạng thái | Lệnh đầy đủ | Dạng ngắn | Kết quả hoặc hành vi |
| --- | --- | --- | --- |
| ☑ | `agkit chat --provider <provider> --model <model> <prompt>` | `agkit c -p <provider> -m <model> <prompt>` | Chạy một lượt. In câu trả lời và ID phiên, hoặc stream JSONL với `--json`. Cả hai tên lệnh cũng nhận JSON qua stdin khi chỉ truyền cờ chung. |
| ☑ | `agkit providers list` | `agkit p l` | `{ providers }`. Mỗi provider có `providerId` và `name`. |
| ☑ | `agkit models list --provider <provider>` | `agkit m l -p <provider>` | `{ providerId, models }`. Mỗi model có `id`, `name` và `effortLevels`. |
| ☑ | `agkit sessions list [--limit <n>] [--cursor <cursor>]` | `agkit s l` | `{ sessions, nextCursor }`. Mỗi phiên có `sessionId`, `createdAtMs` và `updatedAtMs`. |
| ☑ | `agkit sessions history --session-id <id> [--limit <n>] [--before-sequence <n>]` | `agkit s hist --session-id <id>` | `{ sessionId, turns, nextBeforeSequence }` với các lượt đã kết thúc. |
| ☑ | `agkit providers status [-p <provider>]` | `agkit p s [-p <provider>]` | `{ providers }` với trạng thái cài đặt và đăng nhập. |
| ☑ | `agkit providers login -p <provider> [--yes]` | `agkit p log -p <provider> [-y]` | Mở luồng đăng nhập tương tác của CLI gốc. Hỏi xác nhận nếu có thể ghi đè thông tin xác thực. |
| ☑ | `agkit quota show -p <provider>` | `agkit q s -p <provider>` | `{ providerId, available, quotas }` với quota hoặc số liệu sử dụng. |
| ☑ | `agkit --help` | `agkit -h` | Hiện trợ giúp chung và danh sách tên đầy đủ, tên ngắn của các lệnh. Có thể dùng `agkit help`. |
| ☑ | `agkit <lệnh> --help` | `agkit <lệnh> -h` | Hiện cú pháp và các cờ của lệnh, ví dụ `agkit chat --help`. |
| ☑ | `agkit --version` | `agkit -v` | In phiên bản của binary. |

## Định dạng đầu ra

- Mặc định, các danh sách provider, trạng thái, model và phiên in bảng có tiêu đề cột. `quota show` in tóm tắt và bảng hạn mức khi có dữ liệu theo kỳ. `sessions history` hiển thị nội dung theo từng lượt. `chat` in câu trả lời sau khi hoàn tất, kèm `Session ID` để tiếp tục phiên. Lỗi khi thực thi được in trên stderr.
- Với `--json`, các lệnh tra cứu in một đối tượng JSON trên một dòng. `chat` in một sự kiện JSON trên mỗi dòng. Lỗi khi thực thi trả `{"type":"failed","code":"…","message":"…"}` trên stdout. Log chẩn đoán vẫn đi qua stderr.
- Định dạng do `--json` quyết định cho cả đầu vào bằng cờ lẫn stdin. `--help` và `--version` in văn bản. Lỗi cú pháp luôn ghi trên stderr và trả mã `2`.

```sh
agkit models list -p codex
agkit --json models list -p codex
```

## Đầu vào của `chat`

| Dòng lệnh | Trường JSON | Yêu cầu | Ý nghĩa |
| --- | --- | --- | --- |
| `-p`, `--provider <provider>` | `providerId` | Bắt buộc ở cả hai chế độ | `codex`, `opencode` hoặc `agy`. |
| `-m`, `--model <model>` | `model` | Bắt buộc trên dòng lệnh, tùy chọn trong JSON | ID model của provider đã chọn. |
| `<prompt>` | `prompt` | Bắt buộc ở cả hai chế độ | Nội dung của lượt chat, phải có văn bản. |
| `--session-id <id>` | `sessionId` | Tùy chọn | ID từ sự kiện `completed` của một lượt trước. |
| `--effort <effort>` | `effort` | Tùy chọn | Mức suy luận cho lượt này. |
| `--data-dir <path>` | | Tùy chọn ở cả hai chế độ | Thư mục dữ liệu của `agkit`. Truyền qua cờ kể cả khi dùng JSON. |

Các giá trị `effort` được CLI chấp nhận gồm `default`, `none`, `minimal`, `low`, `medium`, `high`, `xhigh`, `max` và `ultra`. Khả năng áp dụng tùy provider và model.

Bỏ `sessionId` để tạo phiên mới. Khi tiếp tục, dùng lại ID do `agkit` trả về và cùng thư mục dữ liệu. Có thể đổi provider hoặc model giữa các lượt.

```sh
agkit chat --provider codex --model "<model-id>" "Ghi nhớ từ cedar"
printf '%s\n' '{"providerId":"codex","prompt":"Ghi nhớ từ cedar"}' | agkit --json chat
```

Ứng dụng gửi một đối tượng JSON tối đa 1 MiB rồi đóng stdin. Các trường JSON có kiểu chuỗi. Trường tùy chọn có thể được bỏ qua hoặc đặt thành `null`. Tên trường ngoài hợp đồng bị từ chối.

## Sự kiện JSONL của `chat`

Khi dùng `--json`, một lượt có thể phát nhiều `answer_delta` và kết thúc bằng `completed` hoặc `failed`.

| `type` | Trường dữ liệu |
| --- | --- |
| `answer_delta` | `text` là toàn bộ câu trả lời tích lũy đến thời điểm đó. |
| `completed` | `sessionId` là ID để tiếp tục phiên, `answer` là câu trả lời cuối. |
| `failed` | `code` là mã lỗi, `message` là thông báo lỗi. |

## Mã thoát

| Mã | Ý nghĩa |
| --- | --- |
| `0` | Lệnh thành công hoặc đã in trợ giúp hay phiên bản. |
| `1` | Lỗi khi thực thi. Chi tiết trên stderr ở chế độ văn bản hoặc trong `failed` trên stdout với `--json`. |
| `2` | Sai cú pháp dòng lệnh. Chi tiết nằm trên stderr. |
| `130` | Lượt chat bị hủy. Mã lỗi là `cancelled`. |

## API tra cứu

- Các lệnh tra cứu nhận tham số qua dòng lệnh. Trong chế độ `--json`, tên trường dùng `camelCase`.
- Dùng `--data-dir` cho các lệnh đọc phiên và truy vấn đúng kho mà `chat` sử dụng. Tra provider, model và quota hoạt động độc lập với SQLite.

### Tra cứu provider và model

- `providers list` dùng cùng tập ID với `chat` gồm `codex`, `opencode` và `agy`. Tên hiển thị đến từ metadata của adapter. Lệnh này chỉ liệt kê năng lực của binary và chạy được khi máy chưa cài CLI của provider.
- `models list` yêu cầu `-p` (`--provider`) và gọi chức năng tra model của adapter. Với Antigravity, lệnh chạy `agy models`. Bảng OpenCode hiển thị ID ngắn, ví dụ `mistral-large-4`. `chat -p opencode -m` nhận cả ID ngắn và ID đầy đủ `opencode/mistral-large-4`. Đầu ra `--json` chứa ID đầy đủ từ adapter. Danh sách `effort` gồm các mức mà cả adapter lẫn `chat` chấp nhận.
- Mỗi lượt chỉ tra model của một provider và giữ hành vi tra cứu của adapter hiện tại. Codex có thể trả danh mục từ cache cục bộ, nên kết quả dùng để chọn model và vẫn có thể bị provider từ chối khi chạy chat. Giữ mã lỗi từ `AgentError` qua lớp chuẩn hóa CLI. Quota và các trường nội bộ của SDK nằm ngoài cấu trúc trả về của lệnh này.

Ví dụ kết quả với một ID model minh họa.

```json
{"providerId":"codex","models":[{"id":"model-a","name":"Model A","effortLevels":["low","medium"]}]}
```

### Trạng thái provider

`agkit providers status` kiểm tra tất cả provider mà `chat` hỗ trợ. Thêm `-p` hoặc `--provider` để kiểm tra một provider. Mỗi mục có `providerId`, `name`, `installed`, `authState` và `binaryPath`. `binaryPath` là `null` nếu CLI chưa được cài. Kết quả vẫn trả mã `0` khi có provider chưa cài hoặc cần đăng nhập.

- Codex kiểm tra bằng `codex login status` và nhận diện thông tin xác thực cục bộ. Antigravity kiểm tra dấu hiệu có profile cục bộ. Các trạng thái được trả gồm `ready`, `not_installed`, `not_authenticated` và `unavailable`.
- OpenCode khi đã cài hiển thị `unverified` trong bảng và trả `authState: null` trong JSON vì xác thực tùy nguồn model. Lệnh trạng thái chỉ kiểm tra binary và đăng nhập, không gọi danh mục model hay quota.

```sh
agkit p s
agkit --json p s -p codex
```

### Đăng nhập provider

`agkit providers login -p <provider>` chuyển stdin và phần tương tác cho CLI gốc. Adapter Codex chạy `codex login`, OpenCode chạy `opencode auth login`, và Antigravity chạy `agy acp --login`. Với OpenCode, chọn nguồn cần kết nối trong màn hình đăng nhập của OpenCode. CLI gốc quản lý thông tin xác thực.

Khi provider cần đăng nhập, `agkit` mở thẳng luồng đăng nhập. Nếu thông tin xác thực đã có hoặc chưa xác minh được trạng thái, như với OpenCode, `agkit` hỏi `[y/N]`. Nhập `y` hoặc `yes` để tiếp tục, `n`, `no` hoặc Enter để bỏ qua. Dùng `-y` hoặc `--yes` để xác nhận trước. Khi cần xác nhận mà stdin không phải terminal, lệnh trả lỗi `confirmation_required` và hướng dẫn dùng `--yes`.

Thêm `--json` để nhận một đối tượng `{ providerId, name, completed }` trên stdout. Lời nhắc tương tác đi qua stderr. `completed: true` phản ánh mã thoát thành công của luồng đăng nhập. Khi người dùng bỏ qua, lệnh trả `completed: false` và mã thoát `0`. `providers status` kiểm tra trạng thái riêng. Lỗi đăng nhập trả `failed` với mã `authentication`. Khi hủy luồng đăng nhập, mã thoát là `130` và mã lỗi là `cancelled`.

```sh
agkit p log -p opencode
agkit --json providers login -p codex --yes
```

### Quota và dữ liệu sử dụng

`agkit quota show -p <provider>` yêu cầu một ID provider. Lệnh lấy quota hoặc thống kê sử dụng qua adapter. Codex đọc rate limit qua app-server, Antigravity gọi `agy -p /quota --output-format json`, còn OpenCode đọc thống kê sử dụng cục bộ trong 24 giờ.

- `available` cho biết có dữ liệu quota hoặc sử dụng. Mỗi mục `quotas` có `name`, `available`, `source`, `status`, `remainingPercent`, `resetAt`, `windows`, `usage`, `summary` và `updatedAt` theo Unix epoch giây. `name` có giá trị khi adapter trả nhóm riêng. Antigravity trả từng nhóm quota mà CLI gốc cung cấp.
- Mỗi mục `windows` có `id`, `name`, `remainingPercent`, `status` và `resetAt`. Giá trị phần trăm chưa được cung cấp là `null`. Dữ liệu OpenCode có `source: "local_usage"` và nằm trong `usage`. Nó chỉ phản ánh mức sử dụng đã ghi nhận, nên `remainingPercent` là `null` và `status` của hạn mức là `unavailable`.
- Khi adapter trả về kết quả thiếu dữ liệu, `available` là `false`. Khi adapter báo lỗi thực thi thì CLI trả `failed` theo hợp đồng mã thoát.

```sh
agkit quota show -p agy
agkit --json q s -p opencode
```

### Đọc phiên và lịch sử

- Hai lệnh mở kho hiện có để đọc dữ liệu SQLite đã commit. Khi chưa có kho, `sessions list` trả danh sách rỗng, còn `sessions history` trả `unknown_session`. Dùng mã `unknown_session` cho cả ID sai định dạng và ID không có trong kho đã chọn, nhất quán với `chat`. Lỗi quyền đọc hoặc schema không tương thích trả lỗi lưu trữ tương ứng.
- `sessions list` sắp theo `createdAtMs` giảm dần, rồi theo `sessionId` giảm dần nếu thời điểm tạo trùng nhau. Truyền lại `nextCursor` nguyên vẹn vào `--cursor`. Cursor sai định dạng trả `invalid_request`. Khóa sắp xếp giữ nguyên khi phiên có lượt mới. Danh sách chỉ trả metadata của phiên.
- `sessions history` trả lượt mới nhất trước. `--before-sequence` là cận trên loại trừ. Mỗi lượt có `sequence`, `providerId`, `model`, `effort`, `status`, `prompt`, `answer`, `error`, `startedAtMs` và `finishedAtMs`. `model` và `effort` phản ánh giá trị yêu cầu đã lưu. `model`, `effort`, `answer` và `error` có thể là `null`. `error` có dạng `{ code, message }` khi có lỗi. Các trạng thái trả về gồm `completed`, `failed`, `cancelled` và `interrupted`.
- `--limit` mặc định là 20 và nhận từ 1 đến 100. `nextCursor` hoặc `nextBeforeSequence` là `null` ở trang cuối. Các lệnh đọc không khởi chạy provider và không thay đổi lượt hoặc mốc lịch sử. Dữ liệu trả ra chỉ dùng ID phiên của `agkit` và các trường công khai trong hợp đồng.

### Thiết kế sau

Thiết kế xóa phiên riêng vì dữ liệu nằm ở SQLite, thư mục làm việc và phiên riêng của provider.
