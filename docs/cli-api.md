# agkit CLI API

## Lệnh

| Lệnh | Hành vi |
| --- | --- |
| `agkit chat -p <provider> -m <model> <prompt>` | Chạy một lượt với nội dung truyền trực tiếp trên dòng lệnh. |
| `agkit chat < request.json` | Chạy một lượt với JSON đọc từ stdin. |
| `agkit help`, `agkit -h`, `agkit --help` | Hiện trợ giúp chung. |
| `agkit help chat`, `agkit chat -h`, `agkit chat --help` | Hiện cú pháp và các cờ của `chat`. |
| `agkit -v`, `agkit -V`, `agkit --version` | In phiên bản của binary. |

## Đầu vào của `chat`

| Dòng lệnh | Trường JSON | Yêu cầu | Ý nghĩa |
| --- | --- | --- | --- |
| `-p`, `--provider <provider>` | `providerId` | Bắt buộc ở cả hai chế độ | `codex`, `opencode` hoặc `antigravity`. |
| `-m`, `--model <model>` | `model` | Bắt buộc trên dòng lệnh, tùy chọn trong JSON | ID model của provider đã chọn. |
| `<prompt>` | `prompt` | Bắt buộc ở cả hai chế độ | Nội dung của lượt chat, phải có văn bản. |
| `--session-id <id>` | `sessionId` | Tùy chọn | ID từ sự kiện `completed` của một lượt trước. |
| `--effort <effort>` | `effort` | Tùy chọn | Mức suy luận cho lượt này. |
| `--data-dir <path>` | | Tùy chọn ở cả hai chế độ | Thư mục dữ liệu của `agkit`. Truyền qua cờ kể cả khi dùng JSON. |

Các giá trị `effort` được CLI chấp nhận gồm `default`, `none`, `minimal`, `low`, `medium`, `high`, `xhigh`, `max` và `ultra`. Khả năng áp dụng tùy provider và model.

Bỏ `sessionId` để tạo phiên mới. Khi tiếp tục, dùng lại ID do `agkit` trả về và cùng thư mục dữ liệu. Có thể đổi provider hoặc model giữa các lượt.

```sh
agkit chat --provider codex --model "<model-id>" "Ghi nhớ từ cedar"
printf '%s\n' '{"providerId":"codex","prompt":"Ghi nhớ từ cedar"}' | agkit chat
```

Ứng dụng gửi một đối tượng JSON tối đa 1 MiB rồi đóng stdin. Các trường JSON có kiểu chuỗi. Trường tùy chọn có thể được bỏ qua hoặc đặt thành `null`. Tên trường ngoài hợp đồng bị từ chối.

## Đầu ra của `chat`

Stdout dùng JSONL, mỗi dòng là một sự kiện. Một lượt có thể phát nhiều `answer_delta` và kết thúc bằng `completed` hoặc `failed`.

| `type` | Trường dữ liệu |
| --- | --- |
| `answer_delta` | `text` là toàn bộ câu trả lời tích lũy đến thời điểm đó. |
| `completed` | `sessionId` là ID để tiếp tục phiên, `answer` là câu trả lời cuối. |
| `failed` | `code` là mã lỗi, `message` là thông báo lỗi. |

## Mã thoát

| Mã | Ý nghĩa |
| --- | --- |
| `0` | Lượt chat thành công hoặc đã in trợ giúp hay phiên bản. |
| `1` | Yêu cầu hoặc lượt chat lỗi. Chi tiết nằm trong sự kiện `failed`. |
| `2` | Sai cú pháp dòng lệnh. Chi tiết nằm trên stderr. |
| `130` | Lượt chat bị hủy. Sự kiện `failed` có `code` là `cancelled`. |
