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

Khi thêm lệnh, cập nhật cú pháp đầy đủ và rút gọn trong tài liệu này. Kiểm tra hai cách gọi cho kết quả tương đương và tên ngắn xuất hiện trong `--help` ở đúng cấp.

## Lệnh

☑ Đã triển khai và kiểm thử. ☐ Đang chờ triển khai hoặc kiểm thử.

| Trạng thái | Lệnh đầy đủ | Dạng ngắn | Kết quả hoặc hành vi |
| --- | --- | --- | --- |
| ☑ | `agkit chat --provider <provider> --model <model> <prompt>` | `agkit c -p <provider> -m <model> <prompt>` | Chạy một lượt. In câu trả lời và ID phiên, hoặc stream JSONL với `--json`. Cả hai tên lệnh cũng nhận JSON qua stdin khi chỉ truyền cờ chung. |
| ☑ | `agkit providers list` | `agkit p l` | `{ providers }`. Mỗi provider có `providerId` và `name`. |
| ☑ | `agkit models list --provider <provider>` | `agkit m l -p <provider>` | `{ providerId, models }`. Mỗi model có `id`, `label` và `effortLevels`. |
| ☑ | `agkit sessions list [--limit <n>] [--cursor <cursor>]` | `agkit s l` | `{ sessions, nextCursor }`. Mỗi phiên có `sessionId`, `createdAtMs` và `updatedAtMs`. |
| ☑ | `agkit sessions history --session-id <id> [--limit <n>] [--before-sequence <n>]` | `agkit s hist --session-id <id>` | `{ sessionId, turns, nextBeforeSequence }` với các lượt đã kết thúc. |
| ☐ | `agkit providers status` | `agkit p s` | Kiểm tra trạng thái cài đặt và đăng nhập của provider. |
| ☑ | `agkit --help` | `agkit -h` | Hiện trợ giúp chung và danh sách tên đầy đủ, tên ngắn của các lệnh. Có thể dùng `agkit help`. |
| ☑ | `agkit <lệnh> --help` | `agkit <lệnh> -h` | Hiện cú pháp và các cờ của lệnh, ví dụ `agkit chat --help`. |
| ☑ | `agkit --version` | `agkit -v` | In phiên bản của binary. |

## Định dạng đầu ra

- Mặc định, `providers list`, `models list` và `sessions list` in bảng có tiêu đề cột. `sessions history` hiển thị nội dung theo từng lượt. `chat` in câu trả lời sau khi hoàn tất, kèm `Session ID` để tiếp tục phiên. Lỗi khi thực thi được in trên stderr.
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
- Dùng `--data-dir` cho các lệnh đọc phiên và truy vấn đúng kho mà `chat` sử dụng. Hai lệnh tra cứu provider và model không mở SQLite.

### Tra cứu provider và model

- `providers list` dùng cùng tập ID với `chat` gồm `codex`, `opencode` và `agy`. Lấy tên hiển thị từ metadata của adapter qua `AgentClient::provider`. Lệnh này chỉ liệt kê năng lực của binary và chạy được khi máy chưa cài CLI của provider.
- `models list` yêu cầu `-p` (`--provider`) và dùng lại `AgentClient::list_models`. Bảng OpenCode hiển thị ID ngắn, ví dụ `mistral-large-4`. `chat -p opencode -m` nhận cả ID ngắn và ID đầy đủ `opencode/mistral-large-4`. Đầu ra `--json` chứa ID đầy đủ từ adapter. Danh sách `effort` gồm các mức mà cả adapter lẫn `chat` chấp nhận.
- Mỗi lượt chỉ tra model của một provider và giữ hành vi tra cứu của adapter hiện tại. Codex có thể trả danh mục từ cache cục bộ, nên kết quả dùng để chọn model và vẫn có thể bị provider từ chối khi chạy chat. Giữ mã lỗi từ `AgentError` qua lớp chuẩn hóa CLI. Quota và các trường nội bộ của SDK nằm ngoài cấu trúc trả về của lệnh này.

Ví dụ kết quả với một ID model minh họa.

```json
{"providerId":"codex","models":[{"id":"model-a","label":"Model A","effortLevels":["low","medium"]}]}
```

### Đọc phiên và lịch sử

- Hai lệnh mở kho hiện có để đọc dữ liệu SQLite đã commit. Khi chưa có kho, `sessions list` trả danh sách rỗng, còn `sessions history` trả `unknown_session`. Dùng mã `unknown_session` cho cả ID sai định dạng và ID không có trong kho đã chọn, nhất quán với `chat`. Lỗi quyền đọc hoặc schema không tương thích trả lỗi lưu trữ tương ứng.
- `sessions list` sắp theo `createdAtMs` giảm dần, rồi theo `sessionId` giảm dần nếu thời điểm tạo trùng nhau. Truyền lại `nextCursor` nguyên vẹn vào `--cursor`. Cursor sai định dạng trả `invalid_request`. Khóa sắp xếp giữ nguyên khi phiên có lượt mới. Danh sách chỉ trả metadata của phiên.
- `sessions history` trả lượt mới nhất trước. `--before-sequence` là cận trên loại trừ. Mỗi lượt có `sequence`, `providerId`, `model`, `effort`, `status`, `prompt`, `answer`, `error`, `startedAtMs` và `finishedAtMs`. `model` và `effort` phản ánh giá trị yêu cầu đã lưu. `model`, `effort`, `answer` và `error` có thể là `null`. `error` có dạng `{ code, message }` khi có lỗi. Các trạng thái trả về gồm `completed`, `failed`, `cancelled` và `interrupted`.
- `--limit` mặc định là 20 và nhận từ 1 đến 100. `nextCursor` hoặc `nextBeforeSequence` là `null` ở trang cuối. Các lệnh đọc không khởi chạy provider và không thay đổi lượt hoặc mốc lịch sử. Dữ liệu trả ra chỉ dùng ID phiên của `agkit` và các trường công khai trong hợp đồng.

### Thiết kế sau

Xem xét `providers status` (`p s`) sau khi các lệnh tra cứu ổn định. Trạng thái cài đặt và đăng nhập có nguồn khác nhau tùy provider. Với quota, Codex và Antigravity báo hạn mức, còn OpenCode hiện đọc thống kê sử dụng cục bộ. Chốt ý nghĩa dữ liệu trước khi đưa ra CLI. Thiết kế xóa phiên riêng vì dữ liệu nằm ở SQLite, thư mục làm việc và phiên riêng của provider.
