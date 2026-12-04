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
6. Mỗi lệnh nghiệp vụ in văn bản dễ đọc mặc định. Khi có cờ chung `--json`, stdout chỉ chứa phản hồi JSON theo [kiểu đầu ra](#kiểu-đầu-ra). Cả hai chế độ dùng chung phần xử lý và mã thoát.
7. Bảng trên terminal đặt cột ID trước, cột tên ngay sau nếu có, rồi đến các thông tin khác.
8. CLI nhận đầu vào và định dạng kết quả. Agent Kit điều phối các lượt, lưu phiên và chọn adapter. Mỗi adapter sở hữu quy tắc riêng của provider, gồm định dạng ID model, nhận diện profile và kiểm tra resume.
9. `providerId` của `agkit` là tên lệnh CLI gốc. Dùng `agy` cho Antigravity. Agent Kit ánh xạ tên này sang ID adapter hiện có khi mở lại phiên đã lưu.
10. Mỗi lệnh chỉ gọi các thao tác cần cho kết quả của chính nó. Tra danh sách model và tra quota là hai API riêng.
11. Trong JSON, dùng trường `name` cho tên hiển thị của provider và model.

Khi thêm lệnh, cập nhật cú pháp đầy đủ và rút gọn trong tài liệu này. Kiểm tra hai cách gọi cho kết quả tương đương và tên ngắn xuất hiện trong `--help` ở đúng cấp.

## Tích hợp qua CLI

Ứng dụng ở bất kỳ ngôn ngữ nào có thể gọi binary `agkit`. Ứng dụng đóng gói đầu vào, gọi tiến trình và đọc kết quả. Rust xử lý adapter, phiên chat, cấu hình MCP và nhúng trực tiếp [catalog duy nhất](../src/catalog.json).

- Gửi một đối tượng JSON của `chat` qua stdin rồi đóng stdin. Với `--json`, đọc từng dòng JSONL trên stdout đến `status: "success"` hoặc `status: "failed"`.
- Dùng `"interactive": true` trong yêu cầu chat để nhận `data.type: "input_required"`. Từ tiến trình khác, gửi `data.requestId` của sự kiện dưới tên `requestId`, kèm `answers`, qua stdin cho `chat answer --stdin` với cùng thư mục dữ liệu.
- Với API tra cứu, đọc một đối tượng JSON từ stdout khi dùng `--json`. Với `mcp install --json-input`, gửi một đối tượng cấu hình qua stdin. Dùng mã thoát để nhận biết kết quả thực thi.

## Tích hợp qua SDK bằng JSON

### Đăng ký và phân phạm vi theo client

`clientId` là ID cố định của app tích hợp, ví dụ `editor`. App đăng ký
một lần trên kho SQLite đang dùng. Lệnh an toàn khi chạy lại và có thể gọi
mỗi lần app khởi động. CLI truyền `--client` hoặc tự dùng ID local
`agkit`. SDK gắn ID từ lúc khởi tạo vào mọi request.

```json
{"command":"clients register","clientId":"editor"}
```

```json
{"status":"success","code":"ok","message":null,"data":{"clientId":"editor","created":true}}
```

Lệnh CLI là `agkit --client editor clients register`, viết ngắn
`agkit --client editor cl reg`.
ID có từ 1 đến 64 ký tự ASCII. Ký tự đầu và cuối là chữ thường hoặc số.
Phần giữa có thể thêm dấu chấm, gạch ngang và gạch dưới. ID được dùng
nguyên dạng. Đăng ký lại trả `created: false`.

`agkit --client editor clients delete --yes` xóa ID `editor` khỏi kho
đang dùng. Tên ngắn là `agkit --client editor cl d -y`. Qua SDK dùng
`{"command":"clients delete","clientId":"editor","yes":true}`. Core chỉ
xóa khi client đã gỡ hết các phiên và mục MCP do nó quản lý. Thành công
trả `data: { clientId, deleted: true }`. CLI hỏi xác nhận khi thiếu
`--yes` và trả `deleted: false` nếu người dùng từ chối.

| Mã | Khi nào trả về |
| --- | --- |
| `invalid_request` | Thiếu `clientId`, giá trị sai định dạng hoặc khác ID đã gắn vào SDK. |
| `client_not_registered` | ID hợp lệ và chưa đăng ký trong kho đang dùng. |
| `confirmation_required` | Yêu cầu xóa client qua SDK thiếu `yes: true`, hoặc CLI thiếu xác nhận khi stdin bị chuyển hướng. |
| `client_reserved` | Yêu cầu xóa client local `agkit`. |
| `client_in_use` | Client còn phiên chat hoặc mục MCP trong sổ theo dõi. |
| `storage_error` | Agent Kit không thể mở hoặc ghi kho đăng ký. |
| `unknown_session` | Phiên không tồn tại trong phạm vi client đang gọi. |
| `input_not_pending` | Yêu cầu nhập không còn chờ hoặc thuộc client khác. |
| `mcp_not_managed` | Client hiện tại không có quyền quản lý mục MCP đang tồn tại. |
| `mcp_server_conflict` | Mục cùng tên khác cấu hình, đang được client khác dùng hoặc đã thay đổi bên ngoài. |

Khi chạy qua backend, backend xác thực app rồi lấy `clientId` từ ánh xạ
nội bộ. Client ID dùng để định tuyến dữ liệu trong Agent Kit.

Các bước triển khai và kiểm thử

1. Thêm bảng client vào SQLite. Gán phiên có sẵn cho ID local `agkit` để
   giữ đường dẫn workspace, lịch sử và liên kết provider.
2. Dùng chung bước kiểm tra ID cho CLI và SDK, kể cả đăng ký và đọc
   danh mục. Phạm vi client áp dụng cho chat, lịch sử, steer, trả lời câu
   hỏi và xóa phiên.
3. Ghi nhận `clientId`, `targetId`, đường dẫn config, tên MCP, kiểu kết nối,
   thông tin cài đặt có thể hiển thị, dấu kiểm tra cấu hình và thời điểm
   vào SQLite. Config gốc giữ thông tin kết nối. Hai client có thể dùng
   chung cấu hình giống nhau. Xóa mục vật lý khi người quản lý cuối cùng
   gỡ và cấu hình vẫn khớp. Khi chưa có bản ghi quản lý, giữ mục config cũ
   và trả `mcp_not_managed`.
4. Kiểm tra đăng ký lặp, xóa client, ID thiếu/sai/chưa đăng ký, migration dữ liệu cũ,
   truy cập chéo phiên, sở hữu MCP chung và thay đổi config từ bên ngoài.

Agent Kit xử lý lệnh, chọn adapter và quản lý phiên. CLI gọi core từ terminal. SDK gọi cùng core từ code ứng dụng.

Khởi tạo bằng `new AgkitClient("editor")` trong TypeScript,
`AgkitClient("editor")` trong Python hoặc
`AgkitClient::for_client("editor".into(), None)` trong Rust. Gọi
`run({ command: "clients register" })` trước các API khác. Nếu dùng
`AgkitClient::open(None)` trong Rust, gửi `clientId` trong từng JSON request.
Nếu chọn thư mục riêng khi tạo SDK client, dùng cùng đường dẫn với
`--data-dir` khi truy cập kho đó từ CLI.

### Kiểu đầu vào

`client.run(input)` nhận `command` là tên lệnh đầy đủ của CLI sau `agkit`, ví dụ `"models list"` cho `agkit models list -p codex`. Mỗi từ cách nhau một dấu cách, còn tham số của lệnh nằm ở các trường riêng ngay cùng cấp. Dùng `"version"` và `"help"` cho hai thao tác thông tin. Lượt chat dùng `command: "chat"` và các trường của `ChatInput`. Dùng key `camelCase` và chỉ truyền các trường đã định nghĩa. Mỗi object có giới hạn 1 MiB khi mã hóa JSON.

Các kiểu dưới đây mô tả hợp đồng để dùng trong code ứng dụng. Binding TypeScript nhận `Record<string, unknown>` và Rust kiểm tra payload khi gọi hàm.

```ts
type ProviderId = "codex" | "opencode" | "agy";

type Effort =
  | "default" | "none" | "minimal" | "low" | "medium"
  | "high" | "xhigh" | "max" | "ultra";

type McpServer =
  | { url: string; type?: string; headers?: Record<string, string>; command?: never }
  | { command: string; args?: string[]; env?: Record<string, string>; url?: never };

type RequestInput = { clientId?: string } & (
    { command: "clients register" }
  | { command: "clients delete"; yes?: boolean }
  | ({ command: "chat" } & ChatInput)
  | { command: "providers list" }
  | { command: "providers status"; providerId?: ProviderId | null }
  | { command: "providers login"; providerId: ProviderId; yes?: boolean }
  | { command: "models list"; providerId: ProviderId }
  | { command: "quota show"; providerId: ProviderId }
  | { command: "sessions list"; limit?: number; cursor?: string | null }
  | {
      command: "sessions history";
      sessionId: string;
      limit?: number;
      beforeSequence?: number | null;
    }
  | { command: "sessions delete"; sessionId: string; yes?: boolean }
  | { command: "chat steer"; sessionId: string; turnId?: string | null; prompt: string }
  | { command: "chat answer"; requestId: string; answers: Record<string, string[]> }
  | { command: "mcp list" }
  | { command: "mcp installed"; targetId?: string | null }
  | { command: "mcp status"; targetId: string; name: string }
  | {
      command: "mcp install";
      targetId: string;
      config: { mcpServers: Record<string, McpServer> };
      replace?: boolean;
    }
  | { command: "mcp remove"; targetId: string; name: string }
  | { command: "version" }
  | { command: "help" }
);

type ChatInput = {
  providerId: ProviderId;
  prompt: string;
  model?: string | null;
  effort?: Effort | null;
  sessionId?: string | null;
  stream?: boolean;
  interactive?: boolean;
  steerable?: boolean;
};
```

- `providerId` dùng `agy` cho Antigravity. `targetId` lấy theo `id` từ `mcp list`. Cấu hình `mcpServers` phải có ít nhất một server và mỗi server chọn `url` hoặc `command`.
- `clientId` có thể bỏ ở đầu vào SDK đã gắn ID. Nếu truyền trường này, giá trị phải trùng ID của SDK.
- `limit` mặc định là 20, nhận số nguyên từ 1 đến 100. Dùng `nextCursor` của trang trước cho `cursor`, hoặc `nextBeforeSequence` cho `beforeSequence` khi đọc lịch sử.
- `sessions delete` yêu cầu `yes: true`. `providers login` gọi luồng đăng nhập của provider gốc và trả `confirmation_required` khi cần xác nhận đăng nhập lại. Bật `replace: true` khi muốn ghi đè mục MCP đã tồn tại.
- Bỏ `sessionId` khi tạo phiên mới. Khi tiếp tục hoặc steer, dùng ID do `agkit` trả về. Mặc định các cờ `stream`, `interactive` và `steerable` là `false`. Quy tắc chọn model và effort dùng chung với [đầu vào chat](#đầu-vào-của-chat).
- `chat steer` dùng `sessionId` và có thể ghim lượt bằng `turnId` từ sự kiện `started`. `chat answer` dùng `requestId` từ `input_required`. Với mỗi `question.id`, truyền mảng `options[].value` đã chọn. Câu hỏi cho nhập tự do nhận chuỗi do người dùng nhập.

### Kiểu đầu ra

`run()` trả một `CommandRun`. Đọc kết quả bằng `readEvent()` trong TypeScript hoặc `read_event()` trong Rust và Python. Lệnh thường phát một kết quả, còn chat có thể phát nhiều sự kiện. Mỗi kết quả hoặc sự kiện dùng chung với CLI `--json` bốn trường `status`, `code`, `message`, `data`. `status` cho biết kết quả hoặc tiến độ. `code` là mã dạng chuỗi để ứng dụng xử lý. `message` chứa thông báo khi lỗi. `data` chứa dữ liệu của thao tác hoặc sự kiện. Trong `data`, trường kiểu `T | null` có mặt với giá trị `null` khi thiếu dữ liệu. Danh sách rỗng trả `[]`. Trường có dấu `?` có thể vắng mặt.

Ví dụ hai kết quả của `sessions delete`.

```json
{"status":"success","code":"ok","message":null,"data":{"sessionId":"…","deleted":true}}
```

```json
{"status":"failed","code":"confirmation_required","message":"Send yes: true to delete the session and its linked provider sessions","data":null}
```

```ts
type ErrorDetail = { code: string; message: string };
type Success<T> = { status: "success"; code: "ok"; message: null; data: T };
type Running<T> = { status: "running"; code: "in_progress"; message: null; data: T };
type Failure = { status: "failed"; data: null } & ErrorDetail;

type ProviderEntry = { providerId: ProviderId; name: string };
type AuthState =
  | "ready" | "not_installed" | "not_authenticated" | "needs_api_key" | "unavailable";
type ProviderStatus = ProviderEntry & {
  installed: boolean;
  authState: AuthState | null;
  binaryPath: string | null;
};

type ModelEntry = { id: string; name: string; effortLevels: string[] };
type QuotaItem = {
  id: string;
  name: string;
  kind: "quota" | "usage";
  source: string | null;
  periodSeconds: number | null;
  remainingPercent: number | null;
  resetAt: string | null;
  status: string | null;
  inputTokens: number | null;
  outputTokens: number | null;
  usedTokens: number | null;
  totalCostUsd: number | null;
};

type SessionSummary = { sessionId: string; createdAtMs: number; updatedAtMs: number };
type FinishedTurn = {
  sequence: number;
  providerId: ProviderId;
  model: string | null;
  effort: string | null;
  status: "completed" | "failed" | "cancelled" | "interrupted";
  prompt: string;
  answer: string | null;
  error: ErrorDetail | null;
  startedAtMs: number;
  finishedAtMs: number;
};

type McpTarget = { id: string; name: string; category: string; detected: boolean };
type McpInstallation = {
  targetId: string;
  name: string;
  transport: "stdio" | "http";
  packageRef: string | null;
  endpointHost: string | null;
  installedAtMs: number;
  updatedAtMs: number;
  state: "configured" | "changed" | "missing" | "unavailable";
};

type RequestResults = {
  "clients register": { clientId: string; created: boolean };
  "clients delete": { clientId: string; deleted: boolean };
  "providers list": { providers: ProviderEntry[] };
  "providers status": { providers: ProviderStatus[] };
  "providers login": ProviderEntry & { completed: boolean };
  "models list": { providerId: ProviderId; models: ModelEntry[] };
  "quota show": { providerId: ProviderId; available: boolean; checkedAt: string; items: QuotaItem[] };
  "sessions list": { sessions: SessionSummary[]; nextCursor: string | null };
  "sessions history": { sessionId: string; turns: FinishedTurn[]; nextBeforeSequence: number | null };
  "sessions delete": { sessionId: string; deleted: boolean };
  "chat steer": { sessionId: string; turnId: string; accepted: boolean };
  "chat answer": { requestId: string; submitted: boolean };
  "mcp list": { targets: McpTarget[] };
  "mcp installed": { servers: McpInstallation[] };
  "mcp status": { targetId: string; name: string; configured: boolean };
  "mcp install": { targetId: string; installed: string[]; overwritten: string[]; unchanged: string[] };
  "mcp remove": { targetId: string; name: string; removed: boolean; released?: true };
  version: { version: string };
  help: { commands: RequestInput["command"][] };
};

type RequestOutput<C extends keyof RequestResults> = Success<RequestResults[C]> | Failure;

type InputQuestion = {
  id: string;
  header: string;
  question: string;
  options: { value: string; label: string; description: string }[];
  allowOther: boolean;
  multiple: boolean;
  maxSelections?: number;
};

type ChatProgress =
  | { type: "started"; sessionId: string; turnId: string }
  | { type: "answer_delta"; text: string }
  | {
      type: "input_required";
      sessionId: string;
      turnId: string;
      requestId: string;
      questions: InputQuestion[];
      expiresAtMs: number;
    };

type ChatOutputEvent =
  | Running<ChatProgress>
  | Success<{ type: "completed"; sessionId: string; answer: string }>
  | Failure;
```

- SDK trả `confirmation_required` nếu `sessions delete` thiếu xác nhận. CLI trả `data.deleted: false` và `status: "success"` nếu người dùng từ chối tại lời nhắc, vì lệnh đã xử lý xong lựa chọn.
- `readEvent()` đọc một `ChatOutputEvent` mỗi lần. Sau phản hồi có `status` là `success` hoặc `failed`, lần đọc tiếp theo trả `undefined` trong TypeScript hoặc `None` trong Python và Rust.
- Các kiểu trên là kiểu tham chiếu để dùng trong ứng dụng. Binding TypeScript trả `Record<string, unknown>`. `agkit --version --json` trả `data.version`. `agkit --help --json` trả nội dung trợ giúp trong `data.text`. Kết quả của `run({ command: "help" })` liệt kê tên lệnh trong `data.commands`.

### Gọi từ code

```ts
import { AgkitClient } from "@2noscript/agent-kit";

const client = new AgkitClient("editor");
const registration = await client.run({ command: "clients register" }).readEvent();
if (registration?.status !== "success") {
  throw new Error(String(registration?.message ?? "Client registration failed"));
}

const models = client.run({
  command: "models list",
  providerId: "codex",
} satisfies RequestInput);
const result = await models.readEvent() as RequestOutput<"models list">;

if (result.status === "failed") {
  console.error(result.code, result.message);
} else {
  console.log(result.data.models);
}

const turn = client.run({
  command: "chat",
  providerId: "codex",
  prompt: "Ghi nhớ từ cedar",
  stream: true,
} satisfies RequestInput);

const firstEvent = await turn.readEvent();
```

Trong Python, truyền `dict` vào `client.run({...})` rồi gọi `await command.read_event()`. Trong Rust, truyền `serde_json::Value` vào `client.run(json!({...}))` rồi gọi `command.read_event().await`. Sau kết quả cuối, lần đọc tiếp theo trả `None` trong Rust và Python hoặc `undefined` trong TypeScript. Khi `data.type` là `input_required`, gửi `chat answer` qua `run(...)` rồi tiếp tục đọc luồng ban đầu đến `status: "success"` hoặc `status: "failed"`.

## Lệnh

☑ Đã triển khai và kiểm thử. ☐ Đang chờ triển khai hoặc kiểm thử.

| Trạng thái | Lệnh đầy đủ | Dạng ngắn | Dữ liệu kết quả hoặc hành vi |
| --- | --- | --- | --- |
| ☑ | `agkit --client <id> clients register` | `agkit --client <id> cl reg` | Đăng ký app trong kho SQLite. Trả `{ clientId, created }`. |
| ☑ | `agkit --client <id> clients delete [--yes]` | `agkit --client <id> cl d [-y]` | Xóa client đã dọn hết dữ liệu quản lý. Trả `{ clientId, deleted }`. |
| ☑ | `agkit chat --provider <provider> --model <model> [--stream] [--interactive] <prompt>` | `agkit c -p <provider> -m <model> [--stream] [--interactive] <prompt>` | Chạy một lượt. `--stream` nhận văn bản từ provider theo từng đoạn. `--interactive` cho phép provider hỏi người dùng. `--json` xuất sự kiện JSONL. Cả hai tên lệnh cũng nhận JSON qua stdin. |
| ☑ | `agkit chat steer --session-id <id> [--turn-id <id>] <prompt>` | `agkit c st --session-id <id> [--turn-id <id>] <prompt>` | Gửi chỉ dẫn vào lượt đang chạy với `--steerable`. Thành công trả `{ sessionId, turnId, accepted }`. |
| ☑ | `agkit chat answer --request-id <id> <answer>` hoặc `agkit chat answer [--request-id <id>] --stdin` | `agkit c a --request-id <id> <answer>` hoặc `agkit c a [--request-id <id>] --stdin` | Gửi câu trả lời cho yêu cầu `input_required` của lượt đang chạy. Trả `{ requestId, submitted }`. |
| ☑ | `agkit providers list` | `agkit p l` | `{ providers }`. Mỗi provider có `providerId` và `name`. |
| ☑ | `agkit models list --provider <provider>` | `agkit m l -p <provider>` | `{ providerId, models }`. Mỗi model có `id`, `name` và `effortLevels`. |
| ☑ | `agkit sessions list [--limit <n>] [--cursor <cursor>]` | `agkit s l` | `{ sessions, nextCursor }`. Mỗi phiên có `sessionId`, `createdAtMs` và `updatedAtMs`. |
| ☑ | `agkit sessions history --session-id <id> [--limit <n>] [--before-sequence <n>]` | `agkit s hist --session-id <id>` | `{ sessionId, turns, nextBeforeSequence }` với các lượt đã kết thúc. |
| ☑ | `agkit sessions delete --session-id <id> [--yes]` | `agkit s d --session-id <id> [-y]` | Xóa các phiên gốc liên kết và dữ liệu của phiên trong `agkit`. Trả `{ sessionId, deleted }` khi hoàn tất hoặc khi người dùng bỏ qua. |
| ☑ | `agkit providers status [-p <provider>]` | `agkit p s [-p <provider>]` | `{ providers }` với trạng thái cài đặt và đăng nhập. |
| ☑ | `agkit providers login -p <provider> [--yes]` | `agkit p log -p <provider> [-y]` | Mở luồng đăng nhập tương tác của CLI gốc. Hỏi xác nhận nếu có thể ghi đè thông tin xác thực. |
| ☑ | `agkit quota show -p <provider>` | `agkit q s -p <provider>` | `{ providerId, available, checkedAt, items }`. Mỗi dòng quota hoặc số liệu sử dụng có cùng bộ trường. |
| ☑ | `agkit mcp list` | `agkit mc l` | `{ targets }` với danh sách client MCP hỗ trợ và trạng thái phát hiện trên máy. |
| ☑ | `agkit mcp installed [--target <id>]` | `agkit mc ls [-t <id>]` | `{ servers }` với các mục MCP do `clientId` hiện tại quản lý. |
| ☑ | `agkit mcp status --target <id> --name <name>` | `agkit mc s -t <id> -n <name>` | `{ targetId, name, configured }` với trạng thái đăng ký trong cấu hình của client. |
| ☑ | `agkit mcp install --target <id> [--file <path> \| --json-input] [--replace]` | `agkit mc i -t <id> [-f <path> \| --json-input] [--replace]` | Nhập một server tương tác hoặc đọc cấu hình qua file hay stdin. Kết quả gồm `{ targetId, installed, overwritten, unchanged }`. |
| ☑ | `agkit mcp remove --target <id> --name <name>` | `agkit mc r -t <id> -n <name>` | `{ targetId, name, removed }`. Có thêm `released: true` khi chỉ dọn bản ghi quản lý. |
| ☑ | `agkit --help` | `agkit -h` | Hiện trợ giúp chung và danh sách tên đầy đủ, tên ngắn của các lệnh. Có thể dùng `agkit help`. |
| ☑ | `agkit <lệnh> --help` | `agkit <lệnh> -h` | Hiện cú pháp và các cờ của lệnh, ví dụ `agkit chat --help`. |
| ☑ | `agkit --version` | `agkit -v` | In phiên bản của binary. |

## Định dạng đầu ra

- Mặc định, các danh sách provider, trạng thái, model, quota và phiên in bảng có tiêu đề cột. `sessions history` hiển thị nội dung theo từng lượt. `chat` in câu trả lời khi hoàn tất hoặc in từng đoạn khi có `--stream`. Cả hai chế độ text in `Session ID` khi lượt hoàn tất. Lỗi khi thực thi được in trên stderr.
- Với `--json`, một lệnh trả một phản hồi JSON trên stdout. `chat` in một phản hồi cho mỗi sự kiện trên một dòng. Lỗi trả `status: "failed"` cùng `code`, `message` và `data: null`. Log chẩn đoán đi qua stderr.
- `--json` áp dụng cả khi nhập bằng cờ và stdin. Lỗi cú pháp trả mã thoát `2` và `code: "invalid_request"` ở chế độ JSON. Ở chế độ mặc định, trợ giúp và phiên bản in văn bản, còn lỗi cú pháp in trên stderr.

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
| `--stream` | `stream` | Tùy chọn | Nhận và hiển thị từng đoạn khi provider gửi về. Mặc định là `false`. |
| `--steerable` | `steerable` | Tùy chọn | Bật streaming và nhận chỉ dẫn bổ sung qua `chat steer`. Mặc định là `false`. |
| `--interactive` | `interactive` | Tùy chọn | Gửi `true` để bật streaming và cho phép Codex, OpenCode hoặc Antigravity hỏi người dùng. Mặc định là `false`. Cờ `--interactive` luôn bật chế độ này, kể cả khi đọc JSON qua stdin. |
| `--data-dir <path>` | | Tùy chọn ở cả hai chế độ | Thư mục dữ liệu của `agkit`. Truyền qua cờ kể cả khi dùng JSON. |

Các giá trị `effort` được CLI chấp nhận gồm `default`, `none`, `minimal`, `low`, `medium`, `high`, `xhigh`, `max` và `ultra`. Khả năng áp dụng tùy provider và model.

Khi bỏ `--effort` hoặc bỏ trường `effort` trong JSON, `chat` chọn mức thấp nhất có trong danh mục của model theo thứ tự `none`, `minimal`, `low`, `medium`, `high`, `xhigh`, `max`, `ultra`. Nếu model không công bố mức suy luận hoặc không tra được mức phù hợp, dùng hành vi mặc định của provider. Biến thể ghi trực tiếp trong ID model vẫn được dùng. Truyền `--effort default` để chủ động chọn hành vi mặc định của provider.

Bỏ `sessionId` để tạo phiên mới. Khi tiếp tục, dùng lại ID do `agkit` trả về và cùng thư mục dữ liệu. Có thể đổi provider hoặc model giữa các lượt.

```sh
agkit chat --provider codex --model "<model-id>" "Ghi nhớ từ cedar"
agkit chat --stream -p opencode -m mimo-v2.6-flash-free "Kể về cách pha trà"
printf '%s\n' '{"providerId":"codex","prompt":"Ghi nhớ từ cedar"}' | agkit --json chat
```

Ứng dụng gửi một đối tượng JSON tối đa 1 MiB rồi đóng stdin. `interactive`, `stream` và `steerable` có kiểu boolean. Các trường còn lại có kiểu chuỗi và các trường chuỗi tùy chọn nhận `null`. Tên trường ngoài hợp đồng bị từ chối.

## Sự kiện JSONL của `chat`

Khi dùng `--json`, một lượt có thể phát nhiều phản hồi `running` và kết thúc bằng đúng một phản hồi `success` hoặc `failed`.

Dùng `--json chat --stream` để nhận delta gốc qua JSONL. Codex dùng App Server, OpenCode dùng sự kiện từ dịch vụ nền của OpenCode và Antigravity dùng `agy --output-format stream-json`. Mỗi adapter trả cùng hợp đồng bên dưới. Có thể dùng `--session-id` để tiếp tục lượt chat với `--stream`.

Với OpenCode, các lượt `--stream`, `--steerable` và `--interactive` dùng chung
dịch vụ nền do CLI OpenCode quản lý. CLI tự khởi động dịch vụ khi có lượt mới
và dịch vụ đã tắt. Agent Kit dùng ID phiên gốc để lọc sự kiện và định tuyến
lệnh điều khiển trên server loopback. Nếu dịch vụ mất kết nối giữa lượt,
Agent Kit báo lỗi cho lượt hiện tại. [Tài liệu CLI OpenCode](https://opencode.ai/docs/cli/#background-service)

| `status` | `data.type` | Trường dữ liệu |
| --- | --- | --- |
| `running` | `started` | `data.sessionId` và `data.turnId` của lượt đã sẵn sàng nhận steer. Chỉ có khi dùng `--steerable`. |
| `running` | `answer_delta` | `data.text` là toàn bộ câu trả lời tích lũy đến thời điểm đó. |
| `running` | `input_required` | `sessionId`, `turnId`, `requestId`, `questions` và `expiresAtMs` nằm trong `data`. Chỉ phát khi bật tương tác và provider thực sự hỏi. |
| `success` | `completed` | `data.sessionId` là ID để tiếp tục phiên, `data.answer` là câu trả lời cuối. |
| `failed` | | `code` và `message` nằm ở cấp gốc. `data` là `null`. |

### Điều hướng lượt đang chạy

Bật `--steerable` khi bắt đầu lượt. Khi adapter sẵn sàng nhận chỉ dẫn, đầu ra
JSONL có phản hồi `{"status":"running","code":"in_progress","message":null,"data":{"type":"started","sessionId":"…","turnId":"…"}}`. Ở chế độ
text, hai ID hiển thị trên stderr trước khi người dùng gửi chỉ dẫn.

```sh
agkit chat --steerable -p codex -m "<model-id>" "Analyze this repository."
# Từ terminal thứ hai, dùng ID vừa nhận.
agkit --json c st --session-id "<session-id>" --turn-id "<turn-id>" "Focus on storage."
```

Dùng cùng `--data-dir` ở hai terminal. `--turn-id` ghim yêu cầu vào đúng lượt,
phù hợp khi tích hợp từ ứng dụng. Nếu bỏ cờ này, lệnh chọn lượt hiện tại của
phiên tại thời điểm đọc. Lệnh báo `no_active_turn` nếu phiên đang rảnh hoặc
lượt chưa bật steering, và `turn_id_mismatch` nếu ID đã thay đổi.

`accepted: true` xác nhận adapter đã nhận phản hồi thành công từ provider cho
chỉ dẫn đó. Lượt chat tiếp tục stream trên tiến trình ban đầu. Các chỉ dẫn đã
xác nhận được lưu cùng lượt để làm ngữ cảnh khi đổi provider. Antigravity dùng
`agy acp` với cờ `--steerable`. OpenCode dùng chế độ giao chỉ dẫn `steer`.
Provider có thể áp dụng chỉ dẫn tại bước xử lý tiếp theo. Nếu chưa có xác nhận,
lệnh có thể trả `timeout` và báo rằng trạng thái giao chỉ dẫn chưa chắc chắn.

Bộ [test steering](../tests/chat_steering.rs) dùng hai tiến trình `agkit`, kho
SQLite tạm và provider giả lập. Chạy riêng trên macOS hoặc Linux bằng
`cargo test --locked --test chat_steering`. OpenCode dùng một HTTP server
loopback để kiểm tra phản hồi và sự kiện giao chỉ dẫn. Antigravity kiểm tra
cả hai thứ tự phản hồi ACP, gồm trường hợp stream chuyển sang RPC mới.

### Hủy lượt đang chạy

Nhấn Ctrl+C trong terminal đang chạy `chat` hoặc gọi `CommandRun.cancel()`
trên lượt chat trong SDK. Lệnh CLI cũng nhận SIGTERM trên Unix.

| Provider | Chế độ | Cơ chế hủy |
| --- | --- | --- |
| Codex | `--stream`, `--steerable`, `--interactive` | Gửi `turn/interrupt` qua stdio của `codex app-server` và chờ trạng thái `interrupted`. |
| OpenCode | `--stream`, `--steerable`, `--interactive` | Gọi `opencode api session.interrupt` với phiên gốc trên dịch vụ nền đã nhận lượt và chờ xác nhận. |
| Antigravity | `--steerable`, `--interactive` | Gửi `session/cancel` qua stdio của `agy acp` và chờ `stopReason: "cancelled"`. |

Agent Kit chờ xác nhận tối đa 3 giây. Nếu lượt dùng tiến trình CLI riêng,
Agent Kit dừng tiến trình đó khi provider từ chối, hết thời gian chờ hoặc lượt
chưa có ID gốc. Dịch vụ nền OpenCode tiếp tục phục vụ các lượt khác. Kết quả
cuối trả mã lỗi `cancelled` và CLI thoát với mã `130`.

### Trả lời câu hỏi của agent

Dùng `--interactive` với Codex, OpenCode 2 hoặc Antigravity (`agy`). Khi agent yêu cầu người dùng chọn hoặc nhập văn bản, `agkit` giữ mở lượt đang chạy. Ở terminal, nhập số thứ tự của lựa chọn hoặc nhập văn bản khi câu hỏi cho phép. Luồng hỏi đáp hỗ trợ văn bản thường và lựa chọn. Yêu cầu nhập bí mật bị từ chối.

```sh
./agkit.sh chat --interactive -p codex -m gpt-6.2-sol 'Hãy hỏi tôi chọn Cedar hoặc Oak, rồi chờ tôi trả lời.'
./agkit.sh chat --interactive -p opencode -m mimo-v2.6-flash-free 'Dùng công cụ question để hỏi tôi chọn Cedar hoặc Oak.'
./agkit.sh chat --interactive -p agy -m gemini-4-hydrogen 'Dùng công cụ ask_question để hỏi tôi chọn Cedar hoặc Oak.'
```

Với `--json` hoặc khi stdin của lượt chat được chuyển hướng, ứng dụng đọc `input_required` để hiện câu hỏi. Mỗi câu hỏi có `id`, `header`, `question`, `options`, `allowOther` và `multiple`. Các lựa chọn có `value`, `label` và `description`. Gửi `value` khi chọn một mục. Nếu có `maxSelections`, số mục chọn phải nằm trong giới hạn đó.

Khi Codex cần phê duyệt một lời gọi MCP trong lượt tương tác, `input_required` chứa tên server, tên công cụ và các lựa chọn `accept` (cho phép một lần) hoặc `decline` (từ chối). Với MCP server thông thường, lựa chọn `allowSession` cho phép mọi công cụ của server đó trong cùng `sessionId` và profile Codex. Agent Kit lưu quyền trong SQLite cùng phiên và xóa quyền khi xóa phiên. Gửi quyết định qua `chat answer` bằng `requestId` và `question.id` của sự kiện.

```sh
# Tiến trình chat. Đọc JSONL trên stdout và giữ tiến trình mở.
printf '%s\n' '{"providerId":"agy","model":"gemini-4-hydrogen","prompt":"Dùng ask_question để hỏi tôi chọn Cedar hoặc Oak.","interactive":true}' |
  ./agkit.sh --json chat

# Tiến trình trả lời. Lấy requestId, ID câu hỏi và value từ input_required.
printf '%s\n' '{"requestId":"<request-id>","answers":{"q1":["2"]}}' |
  ./agkit.sh --json chat answer --stdin
```

Dùng cùng `--data-dir` cho hai tiến trình. Mỗi khóa trong `answers` là ID của câu hỏi từ sự kiện, với giá trị là một mảng chuỗi. Gửi đủ tất cả ID. Dùng `--stdin` cho cả câu trả lời đơn lẻ, nhiều câu hỏi và câu hỏi cho phép chọn nhiều mục. Nếu đã dùng `--request-id`, đối tượng JSON chỉ cần `answers`. Với một câu hỏi nhận một giá trị, terminal cũng hỗ trợ `chat answer --request-id <id> <answer>`.

Antigravity dùng form qua ACP. Với câu hỏi có mục nhập riêng, gửi văn bản theo ID của câu hỏi chính. Adapter chuyển văn bản vào trường `_other` của form gốc. [Tài liệu Antigravity ACP](https://antigravity.google/docs/ide/extensions/acp/)

`submitted: true` xác nhận `agkit` đã nhận câu trả lời. Theo dõi luồng ban đầu để nhận kết quả của provider. Yêu cầu đã trả lời, hết hạn hoặc thuộc lượt đã đóng trả `input_not_pending`. Lượt chờ trả lời tối đa 120 giây và phát `input_timeout` nếu hết thời gian chờ. Giới hạn thời gian của cả lượt vẫn áp dụng.

Chạy bộ [test hỏi đáp](../tests/chat_input.rs) bằng `cargo test --locked --test chat_input`.

## Mã thoát

| Mã | Ý nghĩa |
| --- | --- |
| `0` | Lệnh thành công hoặc đã in trợ giúp hay phiên bản. |
| `1` | Lỗi khi thực thi. Chi tiết trên stderr ở chế độ văn bản hoặc trong `failed` trên stdout với `--json`. |
| `2` | Sai cú pháp dòng lệnh. Chi tiết trên stderr ở chế độ văn bản hoặc trong phản hồi `failed` trên stdout với `--json`. |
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
{"status":"success","code":"ok","message":null,"data":{"providerId":"codex","models":[{"id":"model-a","name":"Model A","effortLevels":["low","medium"]}]}}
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

Thêm `--json` để nhận `{ providerId, name, completed }` trong `data`. Lời nhắc tương tác đi qua stderr. `completed: true` phản ánh mã thoát thành công của luồng đăng nhập. Khi người dùng bỏ qua, lệnh trả `completed: false` và mã thoát `0`. `providers status` kiểm tra trạng thái riêng. Lỗi đăng nhập trả `failed` với mã `authentication`. Khi hủy luồng đăng nhập, mã thoát là `130` và mã lỗi là `cancelled`.

```sh
agkit p log -p opencode
agkit --json providers login -p codex --yes
```

### Quota và dữ liệu sử dụng

`agkit quota show -p <provider>` yêu cầu một ID provider. Lệnh lấy quota hoặc thống kê sử dụng qua adapter. Codex đọc rate limit qua app-server, Antigravity gọi `agy -p /quota --output-format json`, còn OpenCode đọc thống kê sử dụng cục bộ trong 24 giờ.

```sh
agkit quota show -p agy
agkit --json q s -p opencode
```

#### Chuẩn đầu ra quota

- [x] Triển khai và kiểm thử một bộ trường quota dùng chung cho mọi provider.

Mỗi dòng có cùng bộ trường. `kind` là `quota` cho một hạn mức và `usage` cho số liệu sử dụng trong một kỳ thống kê. Codex có thể trả hai dòng hạn mức `5h` và `7d`. Antigravity trả một dòng cho mỗi kỳ trong từng nhóm, ví dụ `gemini/5h`. Hạn mức chung cho tài khoản dùng ID `account`. OpenCode điền các trường token và chi phí trong dòng `usage`.

**Text mặc định**

```text
Quota and usage for codex
ID  NAME     KIND   REMAINING  RESET AT                STATUS  INPUT  OUTPUT  TOKENS  COST USD
--  -------  -----  ---------  ----------------------  ------  -----  ------  ------  --------
5h  5 hours  quota  80%        2026-12-03 19:00 +07:00  ok      none   none    none    none
7d  7 days   quota  65%        none                    ok      none   none    none    none
```

```text
Quota and usage for opencode
ID        NAME         KIND   REMAINING  RESET AT  STATUS  INPUT  OUTPUT  TOKENS  COST USD
--------  -----------  -----  ---------  --------  ------  -----  ------  ------  --------
usage/1d  1-day usage  usage  none       none      none    150    50      200     0.01
```

Luôn dùng cùng thứ tự cột. Các cột `INPUT` và `OUTPUT` tính theo token. Ô thiếu dữ liệu hiển thị `none`. Giờ reset hiển thị theo múi giờ máy chạy, kèm độ lệch UTC. Khi danh sách rỗng, in `No quota or usage data available.` dưới tiêu đề bảng.

**Trường `data` khi truy vấn quota thành công**

| Trường | Kiểu | Quy ước |
| --- | --- | --- |
| `providerId` | string | ID CLI gốc, ví dụ `codex`, `agy`, `opencode`. |
| `available` | boolean | `true` khi `items` có ít nhất một dòng. |
| `checkedAt` | string | Thời điểm hoàn tất truy vấn, định dạng RFC 3339 UTC với hậu tố `Z`. |
| `items` | array | Danh sách dòng quota và số liệu sử dụng theo bộ trường bên dưới. |

| Trường trong `items` | Kiểu | Quy ước |
| --- | --- | --- |
| `id` | string | Khóa ổn định trong phạm vi provider. Thêm nhóm vào ID khi nhiều nhóm có cùng kỳ. |
| `name` | string | Tên hiển thị, ví dụ `Gemini / 5 hours`. Dùng `id` khi thiếu tên từ nguồn. |
| `kind` | string | `quota` hoặc `usage`. |
| `source` | string hoặc `null` | `provider_api` với hạn mức lấy từ provider, `local_usage` với thống kê cục bộ của OpenCode. |
| `periodSeconds` | integer hoặc `null` | Độ dài kỳ theo giây khi đã biết. Với OpenCode, kỳ một ngày tương ứng `86400`. |
| `remainingPercent` | number hoặc `null` | Phần trăm hạn mức còn lại từ `0` đến `100`. |
| `resetAt` | string hoặc `null` | Giờ reset theo RFC 3339 UTC với hậu tố `Z`. |
| `status` | string hoặc `null` | `ok`, `warning`, `exhausted`, `unavailable` hoặc `null` khi chưa biết hay không áp dụng. |
| `inputTokens`, `outputTokens`, `usedTokens` | integer hoặc `null` | Token đầu vào, đầu ra và tổng token. |
| `totalCostUsd` | number hoặc `null` | Chi phí tính theo USD. |

- Mọi khóa trên đều có mặt ở mỗi dòng. Dùng JSON `null` cho trường thiếu hoặc không áp dụng và số `0` cho giá trị bằng 0 đã ghi nhận.
- Giữ trạng thái hạn mức do provider báo khi có. Khi chỉ có phần trăm, `0` là `exhausted`, trên `0` đến `20` là `warning`, trên `20` là `ok`.
- Truy vấn thành công mà không có dòng dữ liệu trả `available: false`, `items: []` và mã thoát `0`. Lỗi thực thi giữ đối tượng `failed` và mã thoát khác `0` theo chuẩn CLI.

```json
{
  "providerId": "codex",
  "available": true,
  "checkedAt": "2026-12-03T09:00:00Z",
  "items": [
    {
      "id": "5h",
      "name": "5 hours",
      "kind": "quota",
      "source": "provider_api",
      "periodSeconds": 18000,
      "remainingPercent": 80,
      "resetAt": "2026-12-03T12:00:00Z",
      "status": "ok",
      "inputTokens": null,
      "outputTokens": null,
      "usedTokens": null,
      "totalCostUsd": null
    },
    {
      "id": "7d",
      "name": "7 days",
      "kind": "quota",
      "source": "provider_api",
      "periodSeconds": 604800,
      "remainingPercent": 65,
      "resetAt": null,
      "status": "ok",
      "inputTokens": null,
      "outputTokens": null,
      "usedTokens": null,
      "totalCostUsd": null
    }
  ]
}
```

```json
{
  "providerId": "opencode",
  "available": true,
  "checkedAt": "2026-12-03T09:00:00Z",
  "items": [
    {
      "id": "usage/1d",
      "name": "1-day usage",
      "kind": "usage",
      "source": "local_usage",
      "periodSeconds": 86400,
      "remainingPercent": null,
      "resetAt": null,
      "status": null,
      "inputTokens": 150,
      "outputTokens": 50,
      "usedTokens": 200,
      "totalCostUsd": 0.01
    }
  ]
}
```

Adapter chuẩn hóa ID, kỳ, số liệu và thời điểm từ CLI gốc. Agent Kit gọi adapter đã chọn. Lớp CLI in bảng hoặc đặt cùng kết quả vào `data` của phản hồi JSON.

### Đọc phiên và lịch sử

- Hai lệnh mở kho hiện có để đọc dữ liệu SQLite đã commit. Khi chưa có kho, `sessions list` trả danh sách rỗng, còn `sessions history` trả `unknown_session`. Dùng mã `unknown_session` cho cả ID sai định dạng và ID không có trong kho đã chọn, nhất quán với `chat`. Lỗi quyền đọc hoặc schema không tương thích trả lỗi lưu trữ tương ứng.
- `sessions list` sắp theo `createdAtMs` giảm dần, rồi theo `sessionId` giảm dần nếu thời điểm tạo trùng nhau. Truyền lại `nextCursor` nguyên vẹn vào `--cursor`. Cursor sai định dạng trả `invalid_request`. Khóa sắp xếp giữ nguyên khi phiên có lượt mới. Danh sách chỉ trả metadata của phiên.
- `sessions history` trả lượt mới nhất trước. `--before-sequence` là cận trên loại trừ. Mỗi lượt có `sequence`, `providerId`, `model`, `effort`, `status`, `prompt`, `answer`, `error`, `startedAtMs` và `finishedAtMs`. `model` và `effort` phản ánh giá trị yêu cầu đã lưu. `model`, `effort`, `answer` và `error` có thể là `null`. `error` có dạng `{ code, message }` khi có lỗi. Các trạng thái trả về gồm `completed`, `failed`, `cancelled` và `interrupted`.
- `--limit` mặc định là 20 và nhận từ 1 đến 100. `nextCursor` hoặc `nextBeforeSequence` là `null` ở trang cuối. Các lệnh đọc không khởi chạy provider và không thay đổi lượt hoặc mốc lịch sử. Dữ liệu trả ra chỉ dùng ID phiên của `agkit` và các trường công khai trong hợp đồng.

### Cấu hình MCP

Catalog có 16 client MCP. Lớp cấu hình Rust đọc và ghi định dạng gốc của từng client. Ví dụ Goose lưu server theo tên dưới khóa `extensions` trong YAML. [Tài liệu cấu hình Goose](https://github.com/aaif-goose/goose/blob/main/documentation/docs/guides/config-files.md)

- `mcp list` trả mỗi client với `id`, `name`, `category` và `detected`. Bảng mặc định đặt `ID` và `NAME` ở hai cột đầu. `mcp status` đọc cấu hình của một client và kiểm tra một tên server. `configured` phản ánh cấu hình trên đĩa.
- `mcp installed` liệt kê mục do app đang gọi quản lý. Dùng `--client`
  để chọn app và `-t` để lọc nơi cài. Bảng theo dõi dùng `clientId`
  cho app sở hữu và `targetId` cho nơi cài, cùng dấu kiểm tra để phát
  hiện sửa đổi ngoài Agent Kit.
- Các app trong cùng kho có thể quản lý cùng một mục khi cấu hình
  giống nhau. `mcp remove` chỉ bỏ bản ghi app đang gọi khi còn app khác
  quản lý mục đó. Khi cấu hình ngoài Agent Kit thay đổi, lệnh trả
  `mcp_server_conflict`. Mục cài trước khi có sổ theo dõi giữ nguyên
  trong file gốc và vẫn xem được bằng `mcp status`.
- `--target` dùng ID chính thức của client trong catalog, ví dụ `codex`, `vscode` hoặc `antigravity`. `--name` là tên server trong `mcpServers`. Cấu hình từ file và stdin có cùng dạng `{ "mcpServers": { ... } }`. HTTP dùng `url` và `headers` tùy chọn. Stdio dùng `command`, `args` và `env` tùy chọn.
- Dùng `-t agy` cho Antigravity CLI với cấu hình `~/.gemini/config/mcp_config.json`. Dùng `-t antigravity` cho Antigravity Editor với cấu hình `~/.gemini/antigravity/mcp_config.json`.
- `-f <path>` đọc cấu hình từ file. `--json-input` hoặc `-f -` đọc một đối tượng JSON qua stdin đến EOF, rồi kiểm tra cấu hình và thực hiện lệnh. Thư viện có thể gọi trực tiếp tiến trình `agkit`, ghi đối tượng JSON vào stdin rồi đóng stdin. Chọn một trong `--file` và `--json-input`. Giới hạn đầu vào JSON là 1 MiB. JSON không hợp lệ trả `invalid_request`.
- Khi không chọn nguồn đầu vào và stdin là terminal, `install` hỏi từng trường theo thứ tự. Hỏi tên MCP server trước, rồi hỏi kiểu kết nối `http` hoặc `stdio`. Chọn `http` thì hỏi URL. Chọn `stdio` thì hỏi lệnh khởi chạy, rồi hỏi từng đối số, mỗi đối số một dòng. Enter ở dòng đối số trống để kết thúc.
- Kiểm tra mỗi câu trả lời ngay tại bước nhập. Nếu giá trị không hợp lệ, hiện lý do và hỏi lại đúng trường đó, giữ các câu trả lời hợp lệ trước đó. Mỗi lượt nhập tương tác chuẩn bị cấu hình cho một server. Sau khi nhập đủ, lệnh dùng cùng bước kiểm tra và lưu như đầu vào từ file.
- Lời nhắc tương tác đi qua stderr. `--json` chỉ điều khiển đầu ra và có thể kết hợp với `--json-input`. Khi stdin không phải terminal, truyền `--file` hoặc `--json-input`. Thiếu cả hai cờ trả `invalid_request` kèm hướng dẫn.
- `install` thêm server mới và trả tên trong `installed`. Cấu hình trùng hoàn toàn của mục đã quản lý trả tên trong `unchanged`. `--replace` cho phép cập nhật mục do app hiện tại quản lý riêng và trả tên trong `overwritten`. `remove` trả `removed: false` khi mục đã vắng mặt.
- Kiểm tra toàn bộ dữ liệu đầu vào và cấu hình hiện có trước khi ghi. Cấu hình đích sai định dạng trả `mcp_config_invalid`. Ghi nguyên tử để giữ file cũ nếu quá trình ghi bị gián đoạn. Kết quả text và JSON chỉ hiển thị thông tin client, tên server và trạng thái thao tác.

```sh
agkit mcp list
agkit mc i -t codex
agkit mcp install -t codex -f .mcp.json
printf '%s\n' '{"mcpServers":{"my-app":{"url":"http://127.0.0.1:4100/mcp"}}}' \
  | agkit --json mc i -t codex --json-input
agkit --json mc s -t codex -n my-app
```

### Xóa phiên

- Dùng `sessionId` từ `sessions list` hoặc sự kiện `completed`. Khi đã tạo phiên với `--data-dir`, truyền lại cùng thư mục để xóa.
- Dùng các ID phiên gốc đã lưu và kiểm tra profile tương ứng. Adapter xóa theo ID bằng `thread/delete` của Codex App Server, `opencode session delete` hoặc `agy conversations clean`. Sau khi từng phiên gốc đã được xóa hoặc xác nhận vắng mặt, xóa lịch sử và thư mục làm việc do `agkit` quản lý. [Codex App Server](https://learn.chatgpt.com/docs/app-server) · [OpenCode](https://opencode.ai/docs/cli/commands) · [Antigravity](https://antigravity.google/docs/cli/conversations/)
- Khi một provider báo lỗi, trả `failed` kèm mã lỗi và tên provider. Lần chạy lại bỏ qua các phiên gốc đã xóa thành công. Trong lúc chờ xóa, `chat` trả `session_deleting`. Lệnh chỉ trả `deleted: true` khi hoàn tất cả phần provider và phần dữ liệu `agkit`.
- Trên terminal, hỏi `[y/N]`. Nhấn Enter để bỏ qua và trả `deleted: false`. Dùng `-y` hoặc `--yes` để xác nhận trước, kể cả khi gọi từ thư viện. Khi cần xác nhận mà stdin không phải terminal, trả `confirmation_required`.
- Lấy khóa của phiên trước khi thay đổi dữ liệu. Nếu phiên bận, trả `session_busy`. Nếu ID không tồn tại, trả `unknown_session` như `sessions history`.

```sh
agkit sessions list
agkit s d --session-id <id>
agkit --json s d --session-id <id> -y
```
