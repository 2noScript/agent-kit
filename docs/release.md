# Phát hành agkit

Bản phát hành dùng GitHub Releases làm nơi tải chung. GitHub Actions dùng runner tiêu chuẩn trên repo public. Workflow chỉ chạy trên repo public để tránh chi phí runner khi đổi sang repo private. [Giá runner GitHub-hosted](https://docs.github.com/en/actions/reference/runners/github-hosted-runners)

## Tài khoản cần dùng

| Kênh | Tài khoản và quyền | Chi phí |
| --- | --- | --- |
| GitHub Actions, Releases và bản Linux | Tài khoản GitHub có quyền push tag và phát hành trên `2noScript/agent-kit`. Actions dùng `GITHUB_TOKEN` để tạo bản nháp. | 0 đồng với repo public và runner tiêu chuẩn. |
| Homebrew tap | Cùng tài khoản GitHub có quyền tạo và cập nhật repo public `2noScript/homebrew-agent-kit`. | 0 đồng. |
| WinGet Community | Tài khoản GitHub để fork `microsoft/winget-pkgs` và gửi PR manifest. Kênh này dùng quy trình duyệt PR của WinGet. | 0 đồng. |

Tham khảo [Homebrew tap](https://docs.brew.sh/How-to-Create-and-Maintain-a-Tap) và [quy trình nộp WinGet](https://learn.microsoft.com/en-us/windows/package-manager/package/repository).

## Build và tạo bản nháp

1. Cập nhật phiên bản trong `Cargo.toml` và `Cargo.lock`, rồi merge thay đổi phát hành vào `main`.
2. Push tag `v*` khớp phiên bản trong `Cargo.toml` để kích hoạt workflow [Build and release agkit](../.github/workflows/release.yml). Ví dụ với phiên bản `0.1.1` đã merge trên `main`.

   ```sh
   git tag v0.1.1
   git push origin v0.1.1
   ```

3. Kiểm tra năm job build. macOS có Apple Silicon và Intel. Linux có x64 và ARM64, build và smoke test trên Ubuntu 22.04. Windows có x64. CI chạy `cargo test --locked`, build release rồi chạy `--version`, `--help`, `--json p l` và lệnh liệt kê phiên với kho SQLite tạm trên binary vừa giải nén.
4. Workflow từ tag tạo `SHA256SUMS`, GitHub Artifact Attestations và bản nháp GitHub Release. Bản nháp chứa `.tar.gz` cho macOS và Linux, `.zip` cho Windows và checksum chung. Mỗi gói kèm `LICENSE`. Release notes tự liệt kê các PR và commit từ tag phiên bản trước. Kiểm tra bản nháp trước khi bấm **Publish release**. [GitHub Releases](https://docs.github.com/en/repositories/releasing-projects-on-github/managing-releases-in-a-repository)

## Đưa bản phát hành lên từng kênh

[Workflow SDK](../.github/workflows/sdk.yml) được mô tả trong [hướng dẫn build thư viện](library-bindings.md).

Sau khi bản GitHub Release công khai, tải artifact `agkit-distribution` từ đúng lần chạy của tag. Artifact này chứa formula Homebrew và manifest WinGet được tạo từ URL theo phiên bản và SHA-256 của đúng file phát hành.

- **Homebrew** — Đưa `Formula/agkit.rb` vào repo `2noScript/homebrew-agent-kit`. Kiểm tra `brew install 2noScript/agent-kit/agkit` và `brew test 2noScript/agent-kit/agkit`. Cú pháp đầy đủ cấp quyền tin cậy cho riêng formula đó. [Homebrew Tap Trust](https://docs.brew.sh/Tap-Trust)
- **WinGet** — Sao chép thư mục `manifests/2/2noScript/Agkit/<version>/` từ artifact vào fork `microsoft/winget-pkgs`. Chạy `winget validate --manifest <thư-mục-manifest>` trên Windows rồi mở PR. Khi PR đã merge và package có trong source, thử `winget install --id 2noScript.Agkit --exact --source winget` và `agkit --version`. [Nộp manifest WinGet](https://learn.microsoft.com/en-us/windows/package-manager/package/repository)
- **Linux** — Tải `.tar.gz` đúng kiến trúc cùng `SHA256SUMS`. Chạy `sha256sum --ignore-missing -c SHA256SUMS` trong thư mục tải về. Có thể xác minh nguồn gốc bằng `gh attestation verify <archive> -R 2noScript/agent-kit`. Sau đó giải nén và đưa `agkit` vào một thư mục trong `PATH`. [Xác minh artifact GitHub](https://docs.github.com/en/actions/how-tos/secure-your-work/use-artifact-attestations/use-artifact-attestations)

## Xác thực và cảnh báo hệ điều hành

Luồng 0 đồng xác minh toàn vẹn bằng SHA-256 và xác minh nguồn gốc build bằng GitHub Artifact Attestation. Homebrew và WinGet kiểm tra checksum của gói khi tải.

- **macOS** — Gatekeeper có thể hỏi khi chạy bản tải trực tiếp. Developer ID và notarization là bước tùy chọn nếu sau này phát hành `.pkg` có danh tính nhà phát hành đã xác minh. Apple Developer Program thường có phí 99 USD/năm. [Apple Developer Program](https://developer.apple.com/programs/)
- **Windows** — SmartScreen có thể hỏi khi chạy binary mới tải. Có thể đăng ký SignPath để ký miễn phí nếu dự án được duyệt. [Microsoft SmartScreen](https://learn.microsoft.com/windows/apps/package-and-deploy/smartscreen-reputation), [SignPath Foundation](https://signpath.org/terms)

## Checklist phát hành

- [x] Tạo workflow build, test, đóng gói và tạo bản nháp cho năm target.
- [x] Tạo checksum, formula Homebrew và manifest WinGet từ cùng bộ asset.
- [ ] Xác nhận cả năm job trên GitHub Actions, nhất là bản Windows. Bộ fixture kiểm thử chat, tiếp tục và xóa phiên hiện chạy trên Unix. Smoke test Windows kiểm tra binary, JSON và mở kho SQLite.
- [ ] Tạo tag đầu tiên, tải thử bản từ Actions, sau đó duyệt và mở bản nháp GitHub Release.
- [ ] Cập nhật tap và kiểm tra Homebrew trên macOS sạch. Nộp PR WinGet và kiểm tra cài đặt trên Windows sạch sau khi PR được duyệt.
