# Nhật ký thay đổi

Các thay đổi đáng chú ý, mới nhất ở trên cùng. Quy trình Deploy từ chối phát hành khi mục Unreleased còn trống, và đóng dấu mục đó bằng phiên bản được phát hành.

## Unreleased

<!-- release banner
title: Mỗi vai trò nên dùng mô hình nào?
text: Xem cấu hình điều phối mà người duy trì Mixdog thực sự dùng, cùng một cấu hình cho gói đăng ký đơn.
picture: drawn:roles
alt: Lead giao việc cho Worker, Reviewer và Web Search, mỗi vai trò dùng một mô hình khác nhau
open: blog:orchestration-models

title: Mixdog có làm AI kém thông minh hơn?
text: Cách Mixdog tránh đọc lại cùng một chỉ dẫn và nhật ký mà không hạ mức suy luận.
picture: drawn:reading
alt: Hai cột cho cùng một tác vụ: đọc đi đọc lại cuộc trò chuyện và tệp, so với chỉ đọc một lần
open: blog:does-mixdog-make-ai-dumber

title: Thống kê Mixdog đã mở công khai
text: Nhờ những người chia sẻ dữ liệu ẩn danh, nay chúng tôi công bố thống kê lập trình AI thực tế vì lợi ích cộng đồng.
picture: drawn:stats
alt: Những mảnh nhỏ từ nhiều người ghép lại thành một biểu đồ
open: site:stats
-->

Bản cập nhật này giúp ghi nhớ tốt hơn nội dung đã trao đổi khi nén các cuộc trò chuyện dài, cho phép khắc phục một lần các sự cố Doctor tìm thấy, đồng thời sửa tình trạng ứng dụng máy tính chậm dần từng chút một sau thời gian dài sử dụng.

### Tính năng mới

- **Trả lời trực tiếp trên thẻ** — Thêm khả năng tự nhập câu trả lời cho cả các thẻ phê duyệt, lệnh và thông tin bí mật; các giá trị như token được giữ trong thẻ ngay cả trên điện thoại, không hiện trong cuộc trò chuyện.
- **Độ rộng cuộc trò chuyện** — Thêm tùy chọn Mặc định, Rộng hoặc Toàn bộ chiều rộng cho cuộc trò chuyện trong Cài đặt → Giao diện (#711).
- **`localhost` trên điện thoại** — Thêm khả năng mở trực tiếp các trang `localhost` của máy tính trong bảng trình duyệt trên điện thoại; những trang điện thoại không hiển thị được vẫn mở dưới dạng màn hình trình duyệt của máy tính như trước.
- **Công thức toán trong câu và bảng** — Thêm hiển thị `$...$` dưới dạng công thức toán trong câu và bảng, trong khi các mức giá như `$10` và biến như `$PATH` vẫn giữ nguyên là văn bản (#712).
- **Sửa chữa cuộc trò chuyện bị hỏng** — Thêm thông báo phía trên ô nhập với nút “Sửa chữa” để giữ lại toàn bộ nội dung trước chỗ hỏng, hoặc “Tiếp tục ở phiên mới” khi không thể sửa chữa (#702).
- **Doctor** — Trong Doctor (mở từ “Chạy chẩn đoán” tại Cài đặt → Hệ thống → Chẩn đoán), thêm nút sửa riêng cho từng sự cố và nút “Sửa tất cả” cho các sự cố có thể tự động khắc phục.
- **Thị phần mô hình theo ngày** — Thêm đường biểu đồ trong Thống kê cho thấy thị phần của 5 mô hình được dùng nhiều nhất thay đổi như thế nào theo từng ngày.
- **Hướng dẫn** — Phần hướng dẫn sau onboarding trên máy tính nay lần lượt giới thiệu các màn hình chính, cùng nút “Xem lại” tại Cài đặt → Chung → Hướng dẫn để mở lại bất cứ lúc nào.

### Thay đổi

- Trong cuộc trò chuyện với bot, bot nay hiển thị toàn bộ bài đăng, bình luận hoặc email sắp gửi qua trình duyệt trên thẻ để bạn chỉnh sửa trước; việc đính kèm tệp và đăng nhập không còn hỏi xác nhận nữa.
- Trên điện thoại nay mở được cả tệp lớn, video phát và tua ngay trong lúc tải, còn tệp Office trong Trực quan hóa được tải xuống đúng bản gốc.
- Trong Trực quan hóa nay có thể lưu tệp đúng bản gốc, kéo ảnh đã phóng to để di chuyển và mở các ảnh cao vừa khít chiều rộng bảng.
- Điều chỉnh màn hình trình duyệt máy tính trên điện thoại để hiển thị sắc nét hơn và chuyển động mượt hơn.
- Thống kê nay hỗ trợ chọn khoảng ngày tùy chỉnh tối đa 90 ngày, và Hiệu năng liệt kê mô hình theo mức suy luận.
- Trong Thống kê, mức suy luận đề xuất nay luôn tính theo 30 ngày gần nhất và chỉ hiện khi tiết kiệm hạn mức rõ rệt.
- Trang Nhà tài trợ trong Cài đặt nay tải danh sách nhà tài trợ và người đóng góp mới nhất, và hiển thị danh sách gần nhất khi ngoại tuyến.
- Các lệnh chạy nền như máy chủ nay không còn đánh dấu cuộc trò chuyện là đang làm việc, trừ khi agent đang chờ lệnh đó.
- Trên Windows, ứng dụng nay ít bị chậm hơn khi các tác vụ dựng hoặc kiểm thử dùng hết bộ xử lý.
- Các câu trả lời và cuộc trò chuyện rất dài nay mở nhanh hơn, bắt đầu từ phần cuối (#709).
- Các trang, video và Trực quan hóa đang ẩn trong ứng dụng máy tính nay tạm nghỉ để dùng ít bộ nhớ hơn, trong khi cuộc gọi, bản ghi âm, phát âm thanh và hình trong hình vẫn tiếp tục.
- Biểu tượng ứng dụng được điều chỉnh bỏ viền bạc và hiển thị rõ nét hơn ở kích thước nhỏ.
- Điều chỉnh các nút để nút ở cạnh dưới trên điện thoại chia đều chiều rộng, nút thêm trong danh sách dùng biểu tượng dấu cộng, còn Xóa/Gỡ dùng chữ đỏ và nút xác nhận màu đỏ đặc.
- Danh sách thả xuống trên máy tính nay vừa khít độ rộng văn bản thay vì kéo dài hết cả cột, giúp mũi tên nằm ngay cạnh chữ.
- Trên máy tính bảng và máy tính màn hình cảm ứng, các nút vốn chỉ hiện khi di chuột (như gỡ tệp đính kèm, mở hoặc hủy tệp đã đổi) nay hiện khi chạm, kèm menu `⋯` trên danh sách nhánh trong Quản lý mã nguồn.
- Nút chọn mô hình trên máy tính và điện thoại nay hiển thị “Kết nối nhà cung cấp” khi chưa có nhà cung cấp nào. Nhấn vào sẽ mở cài đặt Nhà cung cấp, và khi Lead chưa có mô hình thì mô hình đầu tiên bạn chọn sẽ được áp dụng ngay.
- Gửi tin nhắn bằng mô hình không còn khả dụng trên máy tính và điện thoại nay mở bộ chọn mô hình thay vì báo lỗi, đồng thời giữ nguyên nội dung bạn đã nhập.
- Tin nhắn từ phiên khác hoặc bot nay hiển thị tên nơi gửi dưới dạng thẻ phía trên tin nhắn; nhấn vào đó để mở cuộc trò chuyện tương ứng.
- Ảnh và video do agent khởi chạy cùng lúc nay chỉ báo cáo một lần khi tất cả hoàn tất để tiết kiệm token; từng kết quả vẫn hiện ngay khi sẵn sàng.
- Thay đổi cơ chế nén cuộc trò chuyện để ghi nhớ nhiều nội dung trước đó hơn trong các cuộc trò chuyện dài. Chọn một mô hình nhẹ hơn làm Maintainer sẽ giúp giảm chi phí nén.
- Rút gọn chỉ dẫn mặc định và mô tả công cụ để tiết kiệm token trong mỗi cuộc trò chuyện.
- Thay đổi Trực quan hóa trên điện thoại sao cho chạm một lần để chọn tùy chọn và chạm lại để bỏ chọn.
- Trang onboarding nay hiển thị ChatGPT, Claude, Antigravity và Grok ở trên cùng và thu gọn phần còn lại. Ngay khi kết nối một tùy chọn, bạn có thể chọn mô hình để trò chuyện ngay tại đó.
- Dọn dẹp worktree tự động nay cũng xử lý các worktree có thay đổi chưa commit hoặc commit chưa hợp nhất: lưu lại trước khi dọn và khôi phục nguyên trạng khi bạn mở lại cuộc trò chuyện.
- Trên điện thoại hoặc cửa sổ hẹp, nhấn “Xong” sau một bước chuyển sang trình duyệt sẽ quay thẳng lại cuộc trò chuyện.
- Trên thẻ xác nhận nội dung bot sắp gửi qua trình duyệt, khi nội dung quá dài bị cắt bớt thì thẻ nay cho biết có bao nhiêu ký tự đang bị ẩn.
- Bot nay có thể trả lời hoặc hỏi lại bot đã giao việc cho mình, đồng thời Giới hạn chuyển giao giữa các bot mặc định tăng từ 3 lên 10. Giá trị bạn tự đặt vẫn được giữ nguyên (#553).

### Sửa lỗi

- Cập nhật Electron để sửa một lỗ hổng bảo mật đã biết khi phân tích JSON (CVE-2026-143945).
- Sửa lỗi Mixdog tự đóng khi một trang như cửa sổ đăng nhập đóng lại trong lúc agent đang dùng trình duyệt trong ứng dụng (#676).
- Sửa lỗi các dự án trên ổ đĩa mạng ánh xạ như `P:` bị lưu bằng đường dẫn `\\server`, khiến không thể tìm lại được và làm hỏng quá trình dựng (#713).
- Sửa lỗi khởi động lại hoặc gặp sự cố giữa chừng làm mất báo cáo của agent hay tác vụ nền và khiến câu trả lời đang chờ lệnh không thể tiếp tục; câu trả lời bị cắt nay đánh dấu vị trí gián đoạn và báo cáo được gửi lại sau khi khởi động lại.
- Sửa lỗi vị trí đang đọc bị nhảy khi mở cuộc trò chuyện, thu gọn lệnh gọi công cụ, tải ảnh hoặc đang hiển thị câu trả lời trực tuyến.
- Sửa lỗi từ chối do vượt giới hạn tần suất gây ra lỗi lặp lại, báo sai hoặc chặn các mô hình khác; tài khoản hoặc mô hình bị ảnh hưởng nay tạm nghỉ cho đến khi hạn mức được đặt lại.
- Sửa lỗi câu trả lời của Antigravity bị thất bại khi bạn gửi tin nhắn trong lúc mô hình đang làm việc.
- Sửa lỗi terminal của một cuộc trò chuyện mở ở thư mục khác thay vì thư mục làm việc của nó.
- Sửa lỗi màn hình trình duyệt máy tính trên điện thoại chuyển từ video sang ảnh tĩnh hoặc hiển thị lại trang trước đó.
- Sửa lỗi trên điện thoại, nút thả xuống và nút menu tự mở khi bạn bắt đầu cuộn thay vì chỉ mở khi chạm (#717).
- Sửa lỗi chạm nhầm trên điện thoại, máy tính bảng và máy tính màn hình cảm ứng kích hoạt các nút đang ẩn hoặc hủy một tác vụ Studio đang chạy.
- Sửa lỗi một số gói bị thiếu trong Thống kê và một số công việc bị tính hai lần.
- Sửa lỗi bộ chọn mô hình không hiển thị hoặc không chọn được mô hình trong Tách phiên, và bị kéo giãn khắp cửa sổ khi chọn mô hình cho agent.
- Sửa lỗi ảnh bị Dreamina từ chối vẫn ở trạng thái đang chạy và chặn các yêu cầu sau; nay chúng báo lỗi kèm lý do từ Dreamina và tạm dừng ngắn các yêu cầu mới.
- Sửa lỗi cập nhật thất bại do phiên bản cũ vẫn đang đóng, bao gồm trên Linux sau khi đổi đồng hồ hệ thống và trên các máy chủ từ xa đang bận.
- Sửa lỗi các thông báo phía trên ô nhập trên điện thoại, như giới hạn sử dụng, bị nổi cách một khoảng thay vì nằm sát ngay trên ô nhập.
- Sửa lỗi tin nhắn gửi trong lúc agent đang làm việc không được lưu vào bộ nhớ, và các cuộc trò chuyện đã nén hoặc bị gián đoạn bị thiếu trong tìm kiếm cuộc trò chuyện.
- Sửa lỗi chỉ dẫn được chỉnh sửa giữa cuộc trò chuyện không có hiệu lực trong chính cuộc trò chuyện đó.
- Sửa lỗi các trang trong bảng bên chiếm mất tiêu điểm của ô nhập.
- Sửa lỗi agent mất nhiều phút để thay thế văn bản trong tài liệu hoặc bảng tính lớn.
- Sửa lỗi thẻ xác nhận email không hiển thị Bcc, và thao tác Shift+nhấp để bỏ chọn một vùng trong Dọn dẹp bộ nhớ lại chọn đúng vùng đó (#722).
- Sửa lỗi xóa trang PDF, thay thế văn bản trong Word hoặc Excel và xuất PDF bằng LibreOffice có thể làm thay đổi nội dung hoặc tệp khác (#722).
- Sửa lỗi `mixdog exec` vẫn mở suốt tới một giờ sau khi trả lời xong khi một máy chủ do nó khởi chạy vẫn đang hoạt động; nay lệnh kết thúc ngay lập tức và vẫn để máy chủ tiếp tục chạy.
- Sửa lỗi các chương trình do Mixdog mở tự đóng sau vài phút trên Windows, hoặc đóng theo khi Mixdog thoát hay cập nhật trên Windows và Linux (#726).
- Sửa lỗi các chương trình do lệnh đã kết thúc khởi chạy bị đóng và máy chủ agent để lại bị dừng ở lần xuất tiếp theo khi Mixdog thoát hoặc cập nhật; các lệnh đang chạy vẫn được kết thúc như trước.
- Sửa lỗi cửa sổ máy tính hoặc điện thoại liên tục bị ngắt kết nối khi có nhiều thẻ phê duyệt đang chờ.
- Sửa lỗi kết quả nén cuộc trò chuyện bị mất nếu việc lưu gặp sự cố thoáng qua vào cùng thời điểm.
- Sửa lỗi `mixdog exec` đôi khi để lại các thư mục tạm.
- Sửa lỗi gõ chữ, cuộn và mở cuộc trò chuyện trong ứng dụng máy tính chậm dần từng chút một sau thời gian dài sử dụng hoặc sau khi xem nhiều ảnh Studio.
- Sửa lỗi cửa sổ ứng dụng máy tính đột ngột bị trắng và tự tải lại sau khi chuyển qua lại nhiều lần giữa các cuộc trò chuyện có mở trang Trực quan hóa.
- Sửa lỗi lịch chạy hoặc webhook bắt đầu trong lúc bot đang trả lời lại hiện nội dung nội bộ phía trên ô nhập; nay chúng hiện dưới tên riêng và kết thúc ngay khi hủy.
- Sửa lỗi lịch chạy hoặc webhook đang chờ chạy với quyền rộng hơn dự định sau khi khởi động lại ứng dụng.
- Sửa lỗi bot đang làm việc vẫn bị chặn sau khi chạm Giới hạn chuyển giao giữa các bot dù bạn đã trả lời trong cuộc trò chuyện giao việc; câu trả lời của bạn nay giúp bot tiếp tục (#728).
- Sửa lỗi khi lịch chạy hoặc webhook khiến một bot giao việc cho bot khác, kết quả không bao giờ quay lại bot ban đầu (#529).
- Sửa lỗi trong tab pull request, thao tác phê duyệt hoặc hợp nhất có thể áp dụng cho các commit mới hơn những gì đang hiển thị trên màn hình.
- Sửa lỗi đóng tab tệp chưa mở kể từ khi khởi động lại tự đóng mà không hỏi về chỉnh sửa chưa lưu, hoặc không lưu được dù đã nhấn “Lưu”.
- Sửa lỗi chữ đang nhập trên thẻ hoặc vị trí đang đọc bị mất khi chuyển giữa các cuộc trò chuyện hoặc khung chia đôi.

## v1.5.10 - 2026-12-28

<!-- release banner
title: Tùy chỉnh ô nhập
text: Chỉ hiện những nút và thông tin bạn hay dùng nhất.
picture: drawn:composer
alt: Thẻ Mức dùng đang được kéo vào ô nhập
open: settings:composer

title: Bảng linh hoạt
text: Xem cùng lúc các bảng như Tệp và Mức dùng trong nháy mắt.
picture: drawn:panels
alt: Bảng Terminal đang được kéo xuống dưới bảng Tệp
open: panel:files

title: Chế độ cửa sổ riêng
text: Mở cuộc trò chuyện hoặc terminal ở cửa sổ riêng, kể cả trên màn hình khác.
picture: drawn:windows
alt: Thẻ cuộc trò chuyện đang được kéo ra khỏi cửa sổ chính thành cửa sổ riêng
open: window:conversation
-->

Bản phát hành này cho phép bạn tùy chỉnh ô nhập và menu bên trái trên máy tính và điện thoại, mở cuộc trò chuyện cùng các công cụ ở chế độ cửa sổ riêng, và thu gọn lịch sử dùng công cụ thành một dòng phía trên câu trả lời.

### Tính năng mới

- **Kiểu trả lời** — Thêm lựa chọn “Đầy đủ” (mặc định) hoặc “Ngắn gọn” trong Cài đặt → Chung → Kiểu trả lời. “Đầy đủ” giữ một dòng thao tác phía trên mỗi đoạn văn bản; “Ngắn gọn” hiển thị một dòng phía trên đoạn văn bản mới nhất cho biết việc đang diễn ra. Nhấn vào dòng đó để mở các bước thực hiện bên dưới.
- **Hiển thị suy luận** — Thêm khả năng đọc quá trình suy luận của mô hình khi nhà cung cấp chia sẻ thông tin này. Trong lúc mô hình đang suy nghĩ, dòng trạng thái sẽ báo rõ kèm thời gian đã dùng; nhấn vào để đọc phần suy luận.
- **Bộ nhớ lưu trữ** — Thêm mục Cài đặt → Bộ nhớ lưu trữ để xem phần nào đang chiếm dung lượng, xem trước những gì sẽ bị xóa và dọn từng mục hoặc dùng “Dọn dẹp tất cả”. Các lượt tải xuống mới cũng như việc tạo ảnh, video sẽ tự tạm dừng khi dung lượng đĩa trống xuống thấp.
- **Thống kê** — Thêm cửa sổ “Thống kê” để so sánh các mô hình, gói đăng ký và tiện ích mở rộng mà mọi người sử dụng, cùng hiệu năng của mô hình theo từng ngày hoặc theo thời gian. Cửa sổ mở cho những ai tham gia, được hỏi một lần qua cửa sổ bật lên; khi tham gia sẽ tính cả 30 ngày gần nhất của bạn. Ứng dụng chỉ thu thập số liệu sử dụng — không bao giờ thu thập thông tin cá nhân hay nội dung cuộc trò chuyện, mã nguồn hoặc tệp — và cộng gộp số liệu của mọi người để hiển thị trong ứng dụng và trên một trang web công khai. Bạn có thể tắt bất cứ lúc nào trong Cài đặt → Chung; số lượt kết nối và phiên bản ứng dụng vẫn được đếm bất kể bạn có tham gia hay không.
- **Bố cục ô nhập** — Thêm bố cục ô nhập riêng cho máy tính và điện thoại, cũng như riêng cho “Tác vụ mới” và cuộc trò chuyện. Trong Cài đặt → Ô nhập, chọn từ Mức dùng, Ngữ cảnh, Thời gian, Dự án, Cuộc trò chuyện khác, PR, Kết quả, Lịch và Studio; mỗi mục mở ngay phía trên ô nhập.
- **Chế độ cửa sổ riêng** — Thêm cửa sổ riêng cho cuộc trò chuyện, terminal, trình duyệt, Trực quan hóa, Studio và Cài đặt, kể cả trên màn hình khác. Kéo thẻ hoặc tiêu đề bảng ra ngoài để mở và kéo ngược vào trong để đưa về chỗ cũ; đóng cửa sổ của terminal đã tách sẽ kết thúc terminal đó (#420).
- **Bảng linh hoạt** — Thêm khả năng xếp chồng, sắp xếp lại và tách rời các bảng như Tệp và Mức dùng giữa các bảng bên và khung chia bằng cách kéo biểu tượng hoặc tiêu đề của bảng.
- **Bố cục menu bên trái** — Thêm khả năng kéo các mục trong menu chính bên trái và “Mức dùng” trên cả máy tính lẫn điện thoại để đổi vị trí, hoặc ẩn xuống dưới “Thêm” rồi kéo ra lại. Dùng “Đặt lại bố cục mặc định” trong menu “Thêm” để khôi phục bố cục ban đầu.
- **Tài liệu Hangul** — Thêm khả năng đọc, điền trường và ô bảng, chỉnh sửa văn bản và lưu tệp `.hwp` và `.hwpx`. Bản phân phối chỉ hỗ trợ đọc; không hỗ trợ tệp có mật khẩu và DRM (#463, #391).
- **Mở liên kết tệp** — Thêm tùy chọn mở liên kết tệp trong Mixdog hay bằng ứng dụng mặc định của bạn. Chỉ cần chọn một lần, các liên kết sau sẽ mở ngay ở đó; tệp có thể thực thi vẫn hỏi xác nhận trước.
- **Tệp lớn và đa phương tiện** — Thêm khả năng đọc từng phần các tệp PDF trên 10 trang, tệp văn bản lớn và tệp ZIP theo nhu cầu của mô hình. Các mô hình tương thích cũng nhận âm thanh và video dưới 20 MB, và điện thoại nay gửi được mọi loại tệp như máy tính (#538, #354).
- **Rẽ nhánh từ tin nhắn** — Thêm khả năng rẽ nhánh từ bất kỳ tin nhắn nào sang phiên mới bằng “Rẽ nhánh từ đây”, ngoại trừ cuộc trò chuyện với bot và phòng trò chuyện (#685, #698, thanks @aerosmissive-design).
- **Trích dẫn và sao chép** — Thêm khả năng trích dẫn toàn bộ câu trả lời và sao chép văn bản thuần qua “Trích dẫn” và “Sao chép không kèm định dạng” trong menu tin nhắn.
- **Suy luận tự động** — Thêm khả năng đánh giá độ khó yêu cầu bằng mô hình đã kết nối hoặc địa chỉ API riêng của bạn làm mô hình đánh giá (#489).
- **Cuộc trò chuyện bot nhàn rỗi** — Thêm tùy chọn “Nén sẵn khi đang nghỉ” trong Cài đặt → Bot (bật mặc định) để tóm tắt trước các cuộc trò chuyện bot nhàn rỗi trước câu trả lời tiếp theo của bạn.
- **Xóa máy tính đã lưu** — Thêm nút “Quên” để xóa máy tính đã lưu khỏi danh sách máy tính trên điện thoại. Android ẩn thông báo từ máy tính đã quên; iPhone giữ thông báo ở trạng thái im lặng và không hiện nội dung trong Trung tâm thông báo (#687).

### Thay đổi

- Các lệnh terminal đang chờ nhập liệu (như `sudo`, mật khẩu hoặc `y/n`) nay hiển thị thẻ phía trên ô nhập giải thích cần nhập gì và vì sao để bạn trả lời ngay. Khi chưa chắc chắn lệnh có đang chờ nhập hay không, một thông báo sẽ hiện phía trên ô nhập trước để bạn nhấn vào trả lời.
- Các bản cập nhật có tính năng mới nay mở một cửa sổ bật lên nhỏ một lần để giới thiệu những điểm nổi bật.
- Cửa sổ bật lên, ô nhập, hộp kiểm và nút bấm nay dùng chung một giao diện thống nhất giữa máy tính và điện thoại.
- Các dòng, thẻ và danh sách lệnh nay mô tả việc lệnh đang làm bằng ngôn ngữ của bạn thay vì hiện lệnh gốc. Các yêu cầu phê duyệt vẫn hiển thị nguyên lệnh gốc như trước.
- Thẻ phê duyệt nay đặt câu hỏi bằng lời lẽ dễ hiểu và hiện lệnh hoặc nội dung trước. Cạnh “Từ chối” và “Cho phép một lần” chỉ có tối đa một nút cho phép lâu dài tùy theo yêu cầu, như “Cho phép trong cuộc trò chuyện này”; các hành động không thể hoàn tác không bao giờ được làm nổi bật.
- Các phiên trên máy tính mặc định mở ở chế độ “Một tab” để tiết kiệm bộ nhớ; có thể chuyển lại sang “Nhiều tab” trong Cài đặt → Hiển thị → Tab phiên.
- Cuộc trò chuyện mở lại nay tải các tin nhắn đang hiển thị trước, và ứng dụng điện thoại hiển thị ngay cuộc trò chuyện gần nhất cùng danh sách trò chuyện đã lưu mã hóa cục bộ trong lúc đang kết nối với máy tính.
- Với các lệnh chạy lâu, agent nay thỉnh thoảng kiểm tra tiến độ và giữ im lặng khi không có gì cần báo. Danh sách chạy nền chỉ hiển thị những lệnh đã chạy quá 5 giây. Khi một lệnh chạy nền hoặc agent hoàn tất, kết quả chỉ được báo ngắn gọn một lần trong cuộc trò chuyện để tiết kiệm hạn mức.
- Điều chỉnh đầu ra lệnh dài, kết quả tìm kiếm lớn và ảnh cũ để tiêu tốn ít hạn mức hơn nhưng vẫn giữ lại thông tin lỗi và tổng kết cuối cùng.
- Cải thiện quá trình nén cuộc trò chuyện để tự động nạp lại các tệp và kỹ năng đang làm việc sau khi nén, giúp tiếp tục công việc mà không phải đọc lại nội dung cũ. Thời gian chờ tóm tắt cuộc trò chuyện dài cũng được tăng lên tối đa 10 phút để giảm tình trạng gián đoạn giữa chừng.
- Các cuộc trò chuyện dài nay vẫn tiếp tục hoạt động trong lúc bản tóm tắt đang được viết, thay vì dừng lại để chờ. Nếu cuộc trò chuyện đã gần tới giới hạn của chính mô hình, vẫn có thể phải chờ trong chốc lát.
- Mục “Ngữ cảnh” nay giữ số token của từng phần sát với mức dùng thực tế hơn ở các mô hình hỗ trợ và không còn hiện dấu xấp xỉ trước con số, đồng thời tinh chỉnh gọn gàng khoảng cách và bố cục phần chân của cửa sổ Ngữ cảnh.
- Thống nhất nhãn gọi các khoản tính theo giá niêm yết thành “Quy đổi API” trên toàn ứng dụng.
- Danh sách “Mức dùng” và Cài đặt → Nhà cung cấp nay dùng chung một thứ tự nhà cung cấp tùy chỉnh; kéo tên nhà cung cấp để sắp xếp lại.
- Cơ chế tự động chọn kỹ năng nay đọc tối đa 250 ký tự mô tả của mỗi kỹ năng thay vì 100 ký tự (#570).
- Studio trên điện thoại nay được bố trí giống màn hình trò chuyện, gom các công cụ kích thước, chọn và dọn dẹp lên phía trên, đồng thời hiển thị ảnh lớn sắc nét thay vì bị mờ.
- Menu nhánh của “Tác vụ mới” nay có hộp kiểm “Worktree mới” để chỉ tạo worktree mang tên hai từ dễ đọc — dùng chung cho cuộc trò chuyện và các agent của nó — khi được chọn hoặc yêu cầu, đồng thời gập gọn các worktree không dùng.
- Việc dọn dẹp worktree nay dựa theo thời điểm thư mục được dùng gần nhất, cho phép xóa nhiều worktree cùng lúc trong Cài đặt → Worktree và bỏ qua những worktree đang được sử dụng.
- Câu trả lời đang phát trực tuyến nay trượt lên mượt mà thay vì nhảy theo từng dòng, các từ mới hiện dần lên, chuyển động lặp như vòng xoay tải chạy êm ái và các dòng công cụ đóng mở liền mạch cùng lúc.
- Tin nhắn nay hiển thị thời gian gửi cạnh các nút thao tác khi di chuột qua, và luôn hiển thị trên điện thoại.

### Sửa lỗi

- Sửa lỗi gõ chữ trong ô nhập bị chậm khi chia đôi màn hình và trong lúc câu trả lời đang chạy, bao gồm cả khi nhập tiếng Hàn và tiếng Nhật.
- Sửa lỗi trong quá trình làm việc kéo dài, các bước đã hoàn thành không được đánh dấu xong trong danh sách việc cần làm khi kết thúc và các bước agent đã làm xong có thể bị báo là chưa xong; danh sách nay bám sát tiến độ thực tế.
- Sửa lỗi chỉ báo hoàn tất của agent biến mất rồi hiện lại.
- Sửa lỗi không mở được “Trực quan hóa” sau khi ứng dụng chạy trong thời gian dài.
- Sửa lỗi ký ức từ cuộc trò chuyện đã xóa vẫn còn lưu lại, giá trị nhạy cảm xuất hiện trong đầu ra, và hành vi thiếu nhất quán khi chỉnh sửa tài liệu lặp lại hoặc dùng chung thẻ terminal (#702).
- Sửa lỗi thoát hoặc cập nhật ứng dụng làm mất các tin nhắn đang chờ trong hàng đợi và tạm dừng mục tiêu đang chạy; cả hai nay tiếp tục sau khi khởi động lại (#705).
- Sửa lỗi tin nhắn được đưa lại vào ô nhập bị mất tệp đính kèm trùng tên hoặc bị lẫn thông tin ảnh vào văn bản.
- Sửa lỗi trong các cuộc trò chuyện dài, bảng “Thay đổi” vẫn hiện “Tệp này quá lớn để hiển thị ở đây.” ngay cả với các tệp nhỏ vừa được thay đổi.
- Sửa lỗi một mục 0.0% thoáng hiện rồi biến mất trong danh sách Ngữ cảnh, để lại khoảng trống phía sau.
- Sửa lỗi các mục tạo, sửa hoặc xóa trong Bot, Dự án, Lịch, Webhook hoặc Kỹ năng trên điện thoại không hiển thị trên máy tính (và ngược lại) cho đến khi mở lại màn hình; thay đổi nay hiện ngay lập tức.
- Sửa lỗi danh sách thả xuống trong trình duyệt tích hợp không mở hoặc không chọn được mục, địa chỉ `localhost` và IP nhập vào thanh địa chỉ không tải được vì mở bằng `https`, và màn hình điện thoại bị giật trên kết nối chậm hoặc giữ nguyên trang cũ sau khi chuyển thẻ.
- Sửa lỗi cuộc trò chuyện dừng lại kèm thông báo lỗi sau khi đổi nhà cung cấp, tài khoản hoặc mô hình giữa chừng.
- Sửa lỗi khóa OpenAI API từ tổ chức chưa xác minh bị thất bại trên các mô hình suy luận, và nhà cung cấp tùy chỉnh dùng địa chỉ tương thích OpenAI của Google bị lỗi ngay khi mô hình Gemini gọi công cụ.
- Sửa lỗi tính sai một số khoản Quy đổi API, gồm tìm kiếm web, đầu vào âm thanh, chế độ nhanh, yêu cầu Grok Fast dài và ảnh tạo bằng gói đăng ký ChatGPT. Các khoản trước đây có thể xác nhận sai từ lịch sử, như tìm kiếm web bị tính hai lần hoặc sai đơn giá, cũng được điều chỉnh lại một lần.
- Sửa lỗi phím terminal không đọc được ở giao diện sáng trên điện thoại và giao diện tối không áp dụng cho ô nhập trên điện thoại.
- Sửa lỗi vị trí cuộc trò chuyện bị nhảy khi đổi kích thước cửa sổ, khi gửi tin nhắn, khi công cụ bắt đầu hoặc kết thúc hay khi hết lượt, và màn hình vẫn tiếp tục trôi sau khi cuộn lên trên.
- Sửa lỗi cạnh phải của danh sách phiên bị cắt khi cửa sổ hẹp.
- Sửa lỗi Google Antigravity chặn các mô hình Gemini tới vài ngày sau khi hạn mức sử dụng đã được nạp lại (#700).
- Sửa lỗi “Tác vụ mới” từ chối tin nhắn đầu tiên với lý do chưa chọn mô hình dù vẫn hiển thị một mô hình khi chưa lưu “Mô hình chính”.
- Sửa lỗi Claude Opus 5.6 hiển thị chế độ nhanh không được hỗ trợ; các yêu cầu bị từ chối vì chế độ nhanh nay tự thử lại ở tốc độ tiêu chuẩn (#696).
- Sửa lỗi xuất hiện khoảng trống ở vị trí nhánh hoặc tệp phía trên ô nhập điện thoại khi quay lại ứng dụng; các thao tác đọc bị gián đoạn do mất kết nối nay tự thử lại thay vì báo lỗi.
- Sửa lỗi “Trực quan hóa” trên điện thoại không mở được trong lúc máy tính đang tính thay đổi, đè lên bảng bên đang mở khác khi câu trả lời kết thúc, hoặc không hiện ảnh hay phiên bản trên thẻ Trực quan hóa trong cuộc trò chuyện trên điện thoại.
- Sửa lỗi không thể thay đổi “Chế độ xem Markdown mặc định” trong Cài đặt → Chung trên điện thoại.
- Sửa lỗi terminal đang ở cuối bị trôi lên trên khi đổi kích thước hoặc mức thu phóng, và chữ đang gõ bị đè lên đường dẫn thư mục ở đầu dòng trên Windows sau khi di chuyển terminal sang vị trí hẹp hơn hoặc đổi chiều rộng.
- Sửa lỗi Windows bị sập sau thời gian dài xử lý ảnh (#699) và tiến trình chạy nền tự thoát khi Windows từ chối cấp bộ nhớ cho luồng mới.
- Sửa lỗi tiến trình chạy nền bị sập khi khởi động trên macOS 15 và câu trả lời bỏ qua ngôn ngữ ưu tiên của macOS, kể cả khi mở từ Dock (#695).
- Sửa lỗi “Lịch” không hiển thị thời điểm chạy tiếp theo cho lịch vừa lưu, thời gian commit trong lịch sử của Quản lý mã nguồn luôn hiện bằng tiếng Anh, và trợ từ tiếng Hàn không khớp với cách phát âm của tên tiếng Anh đứng trước.
- Sửa lỗi các lệnh `gh api` chỉ đọc được chuyển tiếp (pipe) sang chương trình khác lại hỏi phê duyệt xóa (#697).
- Sửa lỗi tài liệu Word tạo từ HTML để lại tệp PDF kiểm tra trong cùng thư mục, và tài liệu đã chỉnh sửa khi lưu dưới tên khác để lại bản sao chỉnh sửa tại đó (#338).
- Sửa lỗi agent làm việc trên bản sao riêng của dự án không khởi động được khi không thể cài đặt các gói phụ thuộc.
- Sửa lỗi agent đã kết thúc vẫn chặn việc xóa worktree.
- Sửa lỗi con trỏ chuột bị giật khi bật Computer Use và bộ xử lý đang tải hết công suất.
- Sửa lỗi tỷ lệ trúng bộ nhớ đệm hiển thị 100% ngay cả khi một phần lời nhắc không đến từ bộ nhớ đệm.
- Sửa lỗi câu trả lời đã hoàn tất bị yêu cầu lại hoặc kết thúc chỉ với một dấu chấm duy nhất sau khi có kết quả chạy nền gửi về.
- Sửa lỗi các mô hình đã ẩn trong “Quản lý mô hình” vẫn xuất hiện trong bộ chọn mô hình của bảng “Quy trình” (#710, thanks @Clyde0909).
- Sửa lỗi lượt phê duyệt tiếp theo bị hủy kèm lỗi bộ nhớ lưu trữ cũ sau khi bộ nhớ lưu trữ đã khôi phục (#707, thanks @22nsuk).

## v1.5.9 - 2026-12-24

Bản phát hành này cho phép bạn đăng nhập vào các trang web ngay trong ứng dụng khi agent đang làm việc, giữ cho cuộc trò chuyện và các bảng ổn định khi nội dung xuất hiện, đồng thời mở các trang lớn trên điện thoại trong khoảng một giây.

### Tính năng mới

- **Đăng nhập trong ứng dụng** — Thêm khả năng đăng nhập từ bảng trình duyệt của ứng dụng khi agent yêu cầu: đăng nhập trên trang và nhấn “Xong” để tiếp tục, chọn tài khoản đã lưu hoặc nhập vào thẻ, hay hoàn tất từ điện thoại hoặc cho máy tính kết nối từ xa (#680).
- **Danh sách tin nhắn** — Thêm danh sách bên cạnh cuộc trò chuyện trên máy tính hiển thị các tin nhắn của bạn. Nhấp vào một tin nhắn để nhảy tới đó, hoặc nhấn `Alt+Up`/`Alt+Down` (`Cmd+Option+Up`/`Cmd+Option+Down` trên macOS) (#600).
- **Đặt tên tác vụ mới** — Thêm khả năng đặt tên cho “Tác vụ mới” trước tin nhắn đầu tiên, từ menu thẻ hoặc tiêu đề trên máy tính và điện thoại (#671, #674, thanks @Lahai-Roi).
- **Chỉnh sửa Harness qua Mixy** — Thêm hỗ trợ nhờ Mixy đọc và chỉnh sửa hướng dẫn trong Cấu hình Harness, cùng hướng dẫn và nhân cách của chính Mixy (#673).
- **Danh sách mô hình cập nhật trực tiếp** — Thêm tính năng tự động làm mới danh sách mô hình để các mô hình mới xuất hiện trong bộ chọn đang mở mà không cần khởi động lại.

### Thay đổi

- Các phiên tác vụ do bot khởi chạy nay chỉ báo cáo lại một lần, sau khi toàn bộ lệnh chạy nền cho yêu cầu đó hoàn tất (#640, #681).
- Danh sách việc cần làm nay chỉ giữ các bước cần thiết cho yêu cầu hiện tại, tối đa 12 bước.
- Quá trình tạo ảnh, video, giọng nói và nhạc tiếp tục chạy khi bạn gửi tin nhắn khác; kết quả sẽ xuất hiện trong cuộc trò chuyện khi hoàn tất.
- Các trang lớn và nội dung trực quan hóa trên điện thoại nay hiển thị phần đầu trước trong khi tải phần còn lại (5 MB trên mạng 4 Mbps: ~0.5 giây thay vì 9 giây).
- Ứng dụng trên điện thoại mở ngay trang đã lưu, hiển thị cuộc trò chuyện trước danh sách trò chuyện và tải ít tệp hơn cho màn hình đầu tiên.
- Ứng dụng trên điện thoại chỉ chuyển sang phiên bản mới khi bạn chạm vào “Cập nhật”, thay vì tự tải lại.
- Xem màn hình máy tính hoặc trình duyệt tích hợp từ điện thoại nay luôn giữ hình ảnh mới nhất trên kết nối chậm và tự dừng khi bạn rời đi.
- Thao tác phê duyệt, gõ phím và nút “Dừng” trên điện thoại nay vẫn phản hồi nhanh trong khi đang truyền tệp lớn.
- Giảm số lần vẽ lại màn hình khi xem câu trả lời dài, gõ phím, chuyển cuộc trò chuyện và kéo thanh chia để hiển thị mượt mà hơn.
- Giảm mức sử dụng CPU khi nhiều agent chạy cùng lúc và tránh vẽ lại toàn bộ cuộc trò chuyện dài hay danh sách agent và lệnh mỗi giây.
- Đổi trạng thái cuộc trò chuyện sau 30 giây im lặng từ “Không có phản hồi mới” sang “Vẫn đang suy nghĩ”.
- Câu trả lời không dùng công cụ nay chỉ hiển thị thời gian và nút “Sao chép”. Đồng thời bỏ khung nền ở các nút biểu tượng trong thẻ mục tiêu, ghép nối điện thoại, cổng máy chủ và Studio.
- Khi tắt “Tự động đăng nhập”, agent nay hỏi trước thay vì tự ý dùng các tài khoản đã lưu.
- Tính năng tự động nhập từ Chrome không còn ghi đè các lượt đăng nhập bạn đã thực hiện trong ứng dụng.
- “Quyền truy cập PC” — tính năng xử lý yêu cầu quyền quản trị từ điện thoại — không còn cho phép bật mới nữa. Các máy tính đã bật sẵn vẫn hoạt động bình thường.
- Bảng “Mức dùng” nay liệt kê tài khoản đang sử dụng lên đầu tiên (#686).
- Kết nối từ điện thoại bắt đầu qua máy chủ chuyển tiếp nay tự động chuyển sang kết nối trực tiếp ngay khi có thể.
- Studio nay đếm số tác vụ chạy đồng thời riêng cho từng nhà cung cấp: tối đa 10 trên Dreamina, 8 trên OpenAI, Gemini, xAI và NanoGPT, và 4 trên các nhà cung cấp khác.
- Trong cuộc trò chuyện với bot, các nút sao chép, hủy, “Gửi ngay” và thời gian nay nằm trên cùng một dòng bên dưới tin nhắn bạn gửi, đồng thời bỏ hiển thị tên thiết bị gửi trong mọi cuộc trò chuyện.
- Cuộc trò chuyện nay chỉ vẽ lại những dòng thay đổi khi câu trả lời đang tới hoặc công cụ đang chạy, giúp cuộc trò chuyện dài nhẹ hơn cho ứng dụng.
- Nội dung trực quan hóa chuyển động nay được vẽ tách khỏi cửa sổ ứng dụng, nên việc gõ chữ bên cạnh không còn bị khựng.

### Sửa lỗi

- Sửa lỗi cuộc trò chuyện, thanh bên, tiêu đề thẻ, bản xem trước tệp, mục Thay đổi và cài đặt bị nhảy khi nội dung mới xuất hiện hoặc khi thay đổi kích thước bảng.
- Sửa lỗi hoàn tác rồi làm lại trong trình chỉnh sửa tệp làm hỏng nội dung sau khi tệp được tải lại từ đĩa với kiểu xuống dòng khác.
- Sửa lỗi chữ trong ô nhập tin nhắn rung lên xuống khi gõ tiếng Hàn (#679).
- Sửa lỗi mục mức dùng OAuth bị treo khi điền các chi phí còn thiếu và hiển thị giới hạn cũ của nhà cung cấp. Khi gặp lỗi, ứng dụng nay hiển thị thông báo kèm nút “Thử lại” thay vì kẹt ở trạng thái đang tải.
- Sửa lỗi máy tính tự chuyển sang chế độ ngủ khi công việc đang chạy, và thanh tác vụ không nhấp nháy khi câu trả lời chạy nền hoàn tất.
- Sửa lỗi trình duyệt tích hợp làm đơ ứng dụng trên các trang in nhật ký console liên tục và gây sập khi đóng thẻ hoặc cửa sổ bật lên (#672, #676).
- Sửa lỗi bộ chọn máy chủ trên thanh tiêu đề macOS bị nằm sau các nút cửa sổ (#677).
- Sửa lỗi điện thoại gập đang mở vẫn giữ bố cục điện thoại và làm mất thanh bên đã lưu (#670).
- Sửa lỗi thông báo bị lặp khi một tác vụ hoàn thành yêu cầu từ phiên khác (#675).
- Sửa lỗi tin nhắn tiến độ viết giữa các lệnh gọi công cụ trên Claude Opus 5.5 và 5.6, cũng như câu trả lời cho tin nhắn gửi trong lúc Mixdog đang làm việc, bị ẩn thay vì hiện trong cuộc trò chuyện. Nay các nội dung này hiện rõ trong lượt, sau khi xong, khi mở lại cuộc trò chuyện và được đưa vào khi sao chép câu trả lời.
- Sửa lỗi mô hình liên tục nhắc lại thông báo tự động về danh sách việc cần làm trong câu trả lời khi đang làm việc.
- Sửa lỗi agent bên ngoài (ACP) bị treo khi nhận tin nhắn gửi vào cuối lượt và đóng các thẻ công cụ mà không lưu lại (#670).
- Sửa lỗi các lệnh `gh` dùng để bình luận, đánh giá, hợp nhất hoặc xóa trên GitHub bỏ qua bước kiểm tra phê duyệt, kể cả khi được bọc trong dấu ngoặc kép hoặc ký tự thoát (#670).
- Sửa lỗi lưu và tìm kiếm ký ức bị hết thời gian chờ khi mô hình bộ nhớ cục bộ đang bận.
- Sửa lỗi tên cuộc trò chuyện đặt trong lúc câu trả lời đầu tiên đang tạo bị tiêu đề tự động ghi đè (#670).
- Sửa lỗi quá trình nén áp dụng bản tóm tắt cũ sau khi lượt mới đã bắt đầu, hoặc thất bại trên tin nhắn quá lớn (#670).
- Sửa lỗi chuyển sang mô hình dự phòng bị treo khi một tài khoản đã hết hạn mức và tài khoản khác đã đăng xuất (#670).
- Sửa lỗi hủy lệnh chạy nền hiển thị đã xác nhận trước khi lệnh thực sự kết thúc (#670).
- Sửa lỗi lệnh gọi công cụ MCP bị hết thời gian chờ trên máy tính đang bận ngay cả khi phản hồi đã tới.
- Sửa lỗi mục tiêu dừng lại thay vì chuyển bước tiếp theo khi lệnh chạy nền hoàn tất sau thao tác hoàn tác.
- Sửa lỗi biểu đồ và sơ đồ hiện trắng trong các thẻ Trực quan hóa trên điện thoại, và các trang nhúng trong trang khác hiện “Unauthorized.”.
- Sửa lỗi ứng dụng điện thoại phiên bản cũ bị kẹt ở màn hình tải.
- Sửa lỗi khi quay lại ứng dụng điện thoại bị tải chậm hoặc phải kết nối lại từ đầu trong lúc đồng bộ phần còn thiếu; nay ứng dụng chỉ lấy trạng thái mới nhất và hiển thị nhanh hơn nhiều.
- Sửa lỗi ứng dụng máy tính bị đơ nhẹ khi ổ đĩa chậm.
- Sửa lỗi trạng thái “Đang chờ agent” đếm các yêu cầu nối tiếp như thêm agent mới hoặc vẫn còn lưu lại sau khi khởi động lại. Đồng thời sửa lỗi nhãn trạng thái agent bị xuống dòng và thanh cuộn của bộ chọn mô hình bị nhấp nháy.
- Sửa lỗi Antigravity tạo tệp phiên mới làm đầy ổ đĩa mỗi lần đọc danh sách mô hình; các tệp tồn đọng nay được dọn trong nền (#682).
- Sửa lỗi các mô hình thông thường như GPT-6-Luna và GPT-6.1-Terra bị thiếu khỏi danh sách mô hình của OpenAI API sau khi các phiên bản Healthcare của chúng được phát hành (#683).
- Sửa lỗi tiến trình chạy nền tự tắt và làm gián đoạn mọi tác vụ đang chạy khi ổ đĩa đầy. Nếu hết dung lượng khi đang lưu, tệp đang mở trong trình chỉnh sửa hoặc nội dung trực quan hóa đang khôi phục sẽ giữ nguyên nội dung trước đó thay vì bị hỏng.
- Sửa lỗi cửa sổ “Cần khôi phục ứng dụng” hiện lên trong khi ứng dụng vẫn đang hoạt động bình thường khi một trang trong Trực quan hóa bị chậm.
- Sửa lỗi nút “Hủy” và “Gửi ngay” dưới các tin nhắn đang chờ bị lệch hàng. Đồng thời sửa lỗi thanh bên trên điện thoại bị khựng khi đóng.
- Sửa lỗ hổng có thể khiến mật khẩu đã lưu bị đọc qua một đường dẫn bên ngoài ứng dụng.
- Sửa lỗi Google từ chối đăng nhập trong trình duyệt tích hợp.
- Sửa lỗi bỏ sót một số lượt đăng nhập khi nhập từ Chrome. Sau khi cập nhật, hãy nhấn “Nhập” một lần.
- Sửa lỗi không tìm thấy thông tin đăng nhập đã lưu cho các địa chỉ bắt đầu bằng `www.`.
- Sửa lỗi thiếu biểu tượng cho các trang như Google, Naver và Notion.
- Sửa lỗi ảnh xem trước của trang web và nội dung trực quan hóa bị trống.
- Sửa lỗi thao tác chạm đầu tiên ngay sau khi mở bảng bên trên Android bị bỏ qua.
- Sửa lỗi trạng thái “Chưa xác nhận hủy” vẫn còn sau khi đã hủy agent (#684).
- Sửa lỗi nút bên hông chuột nhấn ngoài cửa sổ làm chuyển cuộc trò chuyện.
- Sửa lỗi các trang trực quan hóa đang ẩn tiêu tốn bộ nhớ và tài nguyên máy tính; nay chúng tự giải phóng sau khoảng 10 giây và quay lại đúng vị trí cũ cùng văn bản đã nhập khi mở lại.
- Sửa lỗi agent có thể không biết các tệp đã thay đổi trong kho lưu trữ khi bắt đầu cuộc trò chuyện mới.
- Sửa lỗi chạm vào thông báo trên ứng dụng iPhone không mở cuộc trò chuyện tương ứng, và hai nút “Cho phép” và “Từ chối” trên thông báo không hoạt động.
- Sửa lỗi tự động nén bị tắt trong các tác vụ dài chỉ đọc và tìm kiếm mà không chỉnh sửa tệp.
- Sửa lỗi bảng Mức dùng ước tính giá trị của 1% gói và tổng số tiền quy đổi từ đó quá thấp chỉ vì một bước dùng nhỏ; cả hai nay được tính dựa trên mức dùng của toàn bộ kỳ.
- Sửa lỗi `mixdog exec` kết thúc bằng câu trả lời trước đó thay vì chờ lệnh chạy nền hoàn tất; câu trả lời tiếp theo nay được trả về làm câu trả lời cuối cùng.
- Sửa lỗi đường dẫn Windows trong câu trả lời (như `C:\Users\me\.config`) bị mất dấu gạch chéo ngược hoặc không mở được khi nhấp vào, kể cả thư mục có dấu cách.
- Sửa lỗi địa chỉ thư mục dùng chung (như `\\server\share`) trong câu trả lời bị tự động liên hệ; để an toàn hơn, địa chỉ này nay chỉ mở khi bạn nhấp vào.
- Sửa lỗi liên kết, mã nguồn, trạng thái và số dòng thay đổi khó đọc khi dùng giao diện sáng trên nền tối. Nhãn “Mới” và phiên bản trên bản xem trước nay cũng dễ đọc hơn.
- Sửa lỗi thông báo cảnh báo và lỗi không có nền khi nằm trên ảnh giao diện. Ở nền sáng, ảnh giao diện nay hiển thị trên cả Windows 10, Windows 11 bản cũ hơn, macOS và Linux.
- Sửa lỗi nhập liệu bằng giọng nói trên ứng dụng Android bị cắt mất phần cuối bản ghi. Bản ghi nay bắt đầu ngay khi ngón tay chạm vào nút để giảm tình trạng mất từ đầu tiên; nhạc tạm dừng khi ghi âm, và nếu có cuộc gọi đến hoặc bạn rời khỏi ứng dụng, phần đã nói trước đó vẫn được chuyển thành văn bản.
- Sửa lỗi trong cửa sổ hẹp hoặc trên điện thoại, các lệnh dài trong danh sách lệnh đang chạy phía trên ô nhập tin nhắn bị xuống hai dòng khiến các mục liền kề dính vào nhau; mỗi lệnh nay chỉ chiếm một dòng.
- Sửa lỗi khi nén cuộc trò chuyện, đặc biệt với các agent đã đọc nhiều tệp, nội dung cũ có thể biến mất mà không tạo bản tóm tắt.
- Sửa lỗi ngay sau khi gửi tin nhắn, hoặc khi báo cáo của agent phụ tới trong lúc câu trả lời đang được viết, cuộc trò chuyện bị đẩy lên rồi tụt xuống lại.
- Sửa lỗi mở thẻ Studio trong nền làm việc gõ phím và nhấp chuột bị chậm, và quá trình tạo ảnh thu nhỏ giữ lại ảnh gốc trong bộ nhớ.
- Sửa lỗi terminal bị trắng màn hình sau khi đặt lại đồ họa; nay terminal giữ nguyên nội dung và tiếp tục hoạt động bình thường.
- Sửa lỗi nhấn `Ctrl+W` và `Ctrl+Q` đóng mất cuộc trò chuyện đang xem khi Tab phiên được đặt ở chế độ “Một tab”.
- Sửa lỗi câu trả lời cho các thẻ câu hỏi ở phía trên cùng của cuộc trò chuyện dài xuất hiện chậm thay vì hiện ngay lập tức.
- Sửa lỗi dòng thông báo chuyển giao giữa các agent hiển thị sai vị trí sau khi gửi tin nhắn trong lúc agent đang làm việc.
- Sửa lỗi tác vụ Dreamina bị thất bại khi tải ảnh đã hoàn thành bị lỗi; nay hệ thống tự tải lại mà không tính phí lần hai, hiển thị lý do từ chối và hỗ trợ hủy hàng loạt.
- Sửa lỗi cuộc trò chuyện bị tụt xuống đột ngột khi câu trả lời kết thúc hoặc bị dừng, hay khi bot tiếp tục gửi thêm tin nhắn.
- Sửa lỗi các dòng công cụ biến mất rồi hiện lại, khiến cuộc trò chuyện bị giật nhảy.
- Sửa lỗi số đếm trên dòng công cụ rung lên xuống mỗi khi công cụ chạy.
- Sửa lỗi liên kết, bảng và mã nguồn thoáng quay về dạng văn bản thuần trong lúc câu trả lời đang đến.
- Sửa lỗi ứng dụng bị khựng lại một lúc khi mở cuộc trò chuyện có câu trả lời dài.
- Sửa lỗi trang đăng nhập vẫn giữ nguyên sau khi nhập thông tin đăng nhập từ Chrome; nay trang tự mở lại đúng địa chỉ bạn định truy cập.
- Sửa lỗi terminal và lệnh không khởi chạy được trên Windows khi PowerShell 7 từ Microsoft Store đang chạy sẵn (#689).
- Sửa lỗi mục tiêu bị tạm dừng khi gửi tin nhắn đang chờ bằng “Gửi ngay” trong lúc đang làm việc (#691).
- Sửa lỗi phiên đang chờ agent vẫn đứng yên, không tiếp tục công việc sau khi agent đã hoàn tất (#688).

## v1.5.8 - 2026-12-20

Mixdog cải tiến Harness của agent để bạn có thể tùy chỉnh mọi prompt của Harness trong Cài đặt và tăng tỷ lệ trúng bộ nhớ đệm prompt bằng cách tái sử dụng nhiều nội dung đã lưu hơn.

### Tính năng mới

- **Prompt hệ thống** — Thêm mục Cài đặt › Cấu hình Harness để sửa và sắp xếp lại quy tắc hệ thống, thêm hoặc xóa quy tắc riêng, chọn ngôn ngữ trả lời và xem trước toàn bộ prompt.
- **Hướng dẫn theo vai trò** — Thêm trình chỉnh sửa riêng cho quy tắc chung của Lead và bot và quy tắc của agent phụ. Bạn cũng có thể sửa prompt của Kiểu đầu ra và Chế độ giao việc.
- **Hướng dẫn theo mô hình** — Thêm quy tắc theo nhà cung cấp, mô hình, vai trò và ngôn ngữ phản hồi, kèm bản xem trước các mô hình phù hợp.
- **Dùng công cụ** — Thêm công tắc cho từng công cụ trong Cấu hình Harness. Với mỗi loại phiên, bạn có thể chọn công cụ tải ngay khi mở cuộc trò chuyện mới hoặc chỉ tải khi cần.
- **Nén trong nền** — Thêm công tắc trong Cài đặt › Ngữ cảnh › Nén. Tùy chọn này bật theo mặc định để chuẩn bị bản tóm tắt trước khi cuộc trò chuyện đạt giới hạn.
- **Giới hạn hiển thị** — Thêm menu trong bảng Mức dùng ở thanh bên để ẩn từng giới hạn của mỗi nhà cung cấp (#644).

### Thay đổi

- Các agent phụ của Codex có cùng vai trò trong một cuộc trò chuyện có thể dùng lại cùng phần đầu của prompt đã lưu trong bộ nhớ đệm.
- Khi tự động chuyển mô hình, Mixdog tiếp tục dùng mô hình dự phòng đang hoạt động nếu bộ nhớ đệm prompt vẫn dùng được, ngay cả khi hạn mức của mô hình chính đã được cấp lại.
- Khi nén, Mixdog dùng lại prompt đã lưu trong bộ nhớ đệm để tóm tắt trong nền, giữ các yêu cầu gần đây và kết quả kiểm tra, đồng thời bỏ thông báo phụ trong cuộc trò chuyện.
- Trong Quy trình, bạn có thể chỉnh sửa cả hướng dẫn, nhân cách và mô hình của các agent tích hợp. Với tệp hướng dẫn trong thư mục dự án hoặc thư mục cá nhân, hãy vào Cài đặt › Cách làm việc.
- Khi thiết lập, Mixdog đề xuất cài Git nếu cần và hiển thị “Đang kiểm tra…” thay vì “Đã kết nối” cho đến khi đọc xong thông tin đăng nhập của từng nhà cung cấp.
- Nhập liệu bằng giọng nói dùng ngôn ngữ của bạn và tính năng phát hiện giọng nói của Silero để phân biệt câu trả lời ngắn với tạp âm. Trên Android, bản ghi WAV đã được nhập đúng cách.
- Gợi ý tin nhắn tiếp theo ẩn khi bạn gõ và hiện lại khi xóa hết nội dung. Trên điện thoại, vuốt sang phải trên ô nhập để dùng gợi ý.
- Gợi ý chỉ chiếm một dòng, không có nhãn `Tab`. Mixdog không gợi ý khi mới trò chuyện hoặc sau lượt bị lỗi hay gián đoạn, đồng thời loại bỏ câu hỏi, lời khen và gợi ý quá dài.
- Chuyển “Xác nhận câu trả lời cho câu hỏi” và “Gợi ý tin nhắn tiếp theo” từ Cài đặt › Hiển thị sang Cài đặt › Chung.
- Ẩn “Đang suy nghĩ” khi công cụ chạy hoặc có trạng thái khác. Thời gian và số token hiện sau 2 giây; thời gian làm việc không tính lúc chờ trả lời hoặc phê duyệt.
- Số token được ước tính theo văn bản, đối số công cụ và suy luận nhận được, không tính trùng khi thử lại. Ước tính không giảm trong lượt và về 0 sau khi nén.
- Để tiết kiệm bộ nhớ, Mixdog dỡ hầu hết các cuộc trò chuyện bạn không xem sau khoảng 1 phút thay vì 10 phút.
- Mixdog giảm ghi đĩa: bỏ qua danh sách chat và cookie không đổi, gộp cập nhật chỉ mục và tránh sao chép lặp khi theo dõi thay đổi.
- Mục Mức dùng có bảng đơn giản hơn trên máy tính và điện thoại, phần tóm tắt 2×2 trên điện thoại và biểu tượng nhà cung cấp hình tròn ở thanh bên.
- Bỏ hiệu ứng làm mờ nền để cuộn trò chuyện mượt hơn trên điện thoại. Các nút dưới tin nhắn nhỏ hơn và các bảng trượt ra từ vị trí bạn thả tay (#645).

### Sửa lỗi

- Sửa lỗi Doctor báo cơ sở dữ liệu bộ nhớ vẫn hoạt động dù đã dừng hoặc báo thiếu Git khi chưa kiểm tra. Terminal nay thông báo nếu đang có lượt kiểm tra khác.
- Sửa lỗi Doctor mở sai trang cài đặt khi sửa mô hình cục bộ. Giờ đây, Doctor mở thẳng trang mô hình cục bộ tích hợp.
- Sửa lỗi cơ sở dữ liệu bộ nhớ không khởi động trên Arch Linux hoặc trên hệ thống dùng thiết lập vùng tiếng Nga (#642, #643).
- Sửa lỗi để lại khoảng trống hoặc làm biến mất nút Git phía trên ô nhập tin nhắn sau khi tạo commit.
- Sửa lỗi lệnh gọi công cụ và tin nhắn sau đó xuất hiện trước phần trả lời lẽ ra phải hiển thị trước.
- Sửa lỗi hiện “Tool” thay cho tên bước khi bước chạy nền hoàn tất. Công cụ ẩn như đặt câu hỏi không còn báo hoàn tất, kể cả trong cuộc trò chuyện cũ.
- Sửa lỗi tiêu đề cuộc trò chuyện bị cắt giữa một ký tự khi quá trình tạo tiêu đề dừng sớm. Mixdog nay thử mô hình tiếp theo trong cấu hình.
- Sửa lỗi điện thoại phát lại câu trả lời hoặc mất vị trí đang đọc khi kết nối lại hoặc mở lại ứng dụng từ nền. Giờ đây, cuộc trò chuyện cập nhật trong một lần.
- Sửa lỗi Tìm để kết quả nằm ngoài màn hình trong câu trả lời dài. Giờ đây, đoạn văn bản khớp nằm giữa màn hình (#648).
- Sửa lỗi máy tính vẫn ghi hình màn hình sau khi bạn kết thúc chia sẻ màn hình từ xa (#660).
- Sửa lỗi điện thoại bị kẹt khi gửi tin nhắn qua máy chủ chuyển tiếp lúc máy tính kết nối lại (#659).
- Sửa lỗi Antigravity ACP từ chối lệnh gọi công cụ hợp lệ sau khi hủy hoặc kết nối lại (#615, #619, thanks @oneulddu).
- Sửa lỗi Antigravity tự đóng khi công cụ vẫn đang chạy trong nền (#616).
- Sửa lỗi Antigravity CLI lưu token đăng nhập vào chuỗi khóa đăng nhập của macOS thay vì các tệp riêng (#617).
- Sửa lỗi thông báo khi tiếp tục phiên khiến mô hình hiểu nhầm rằng các agent Mixdog và tác vụ nền đã khởi động lại cùng Antigravity (#620).
- Sửa lỗi Hoàn tác không thể chỉ xóa tin nhắn đã chọn khỏi hàng đợi của một agent đang bận (#579, thanks @22nsuk).
- Sửa lỗi agent phụ tải tất cả công cụ cùng lúc khi tiếp tục làm việc thay vì chỉ tải khi cần (#581, thanks @jiisq).
- Sửa lỗi Thử lại hiển thị hướng dẫn tự động viết tiếp như tin nhắn của bạn sau khi câu trả lời bị ngắt giữa chừng.
- Sửa lỗi câu hỏi mới và yêu cầu phê duyệt chiếm tiêu điểm bàn phím hoặc cuộn xuống cuối khi bạn đang đọc tin nhắn cũ.
- Sửa lỗi phiên bot bỏ qua cài đặt ngữ cảnh của mô hình hoặc các thay đổi trong `AGENT.md` và những hướng dẫn khác (#638, #587).
- Sửa lỗi danh sách webhook bị trống cho đến khi mở Dự án và các tác vụ chạy theo lịch hoặc qua webhook không trả kết quả về cho bot (#614, #629).
- Sửa lỗi hết thời gian chờ khi nén nhưng lại báo vượt giới hạn ngữ cảnh (#583).
- Sửa lỗi trạng thái hiện một câu ngẫu nhiên thay vì “Đang nén cuộc trò chuyện” khi chờ bản tóm tắt được tạo trong nền.
- Sửa lỗi chỉ báo mức sử dụng ngữ cảnh tăng giảm liên tục sau khi nén.
- Sửa lỗi phản hồi bị ngắt do lỗi nén thay vì thử lại theo cách thông thường khi không dùng được yêu cầu tóm tắt trong bộ nhớ đệm (#661, thanks @Lahai-Roi).
- Sửa lỗi trên Windows khiến lệnh vẫn chạy và thay đổi tệp sau khi hết thời gian chờ khởi động (#663, thanks @Lahai-Roi).
- Sửa lỗi trên Windows khiến thay đổi của agent biệt lập không thể hợp nhất vào dự án theo dõi liên kết tượng trưng đến tệp (#665, thanks @Lahai-Roi).
- Sửa lỗi yêu cầu đang xử lý có thể thất bại khi bạn chuyển ứng dụng trên thiết bị di động đúng lúc mất kết nối (#667).
- Sửa lỗi trên máy tính bảng và điện thoại gập đang mở: Enter gửi tin thay vì xuống dòng, nút Quay lại đóng ứng dụng thay vì màn hình hiện tại (#668).

## v1.5.7 - 2026-12-17

Bản phát hành này bổ sung tính năng dọn dẹp điểm kiểm tra thủ công và tự động, giúp các cuộc trò chuyện dài trên Antigravity ACP ổn định hơn và loại bỏ khoảng trống thừa phía trên ô nhập tin nhắn trên điện thoại.

### Tính năng mới

- **Điểm kiểm tra của dự án** — Bổ sung mức dung lượng lưu trữ và nút “Xóa tất cả điểm kiểm tra” trong Cài đặt dự án › Điểm kiểm tra. Việc xóa điểm kiểm tra vẫn giữ nguyên tệp, cuộc trò chuyện và lịch sử Git (#589).
- **Tự động dọn dẹp** — Bổ sung tùy chọn “Dọn dẹp điểm kiểm tra khi phiên tự động bị xóa” trong Cài đặt › Chung › Phiên. Tùy chọn này bật theo mặc định và vẫn giữ lại các điểm kiểm tra mà phiên khác đang dùng.

### Thay đổi

- Thay đổi hồ sơ mới để lưu trữ phiên sau 7 ngày không hoạt động và xóa chúng sau 30 ngày kể từ khi lưu trữ. Các cài đặt hiện có vẫn giữ nguyên.
- Thay đổi `session` `send` trong cuộc trò chuyện bot để chấp nhận `notify: false`. Dùng tùy chọn này để bỏ qua thông báo hoàn tất tự động khi phiên còn lại trả lời trực tiếp (#590).
- Thay đổi cách agent chọn mô hình. Khi chỉ đặt mức suy luận, agent vẫn giữ nguyên mô hình và các mô hình dự phòng của vai trò đó. Khi nêu tên một mô hình cụ thể, agent chỉ dùng riêng mô hình đó.
- Thay đổi runtime bộ nhớ trên Windows để bao gồm tệp `vector.dll` đã ký số (#602).

### Sửa lỗi

- Sửa lỗi Antigravity ACP đánh dấu một lượt là đã hoàn tất khi mô hình chỉ in ra lệnh gọi công cụ và kết quả mà không thực sự chạy công cụ (#598).
- Sửa lỗi Antigravity ACP gửi lại các yêu cầu quá kích thước sau khi nén hoặc dùng sai giới hạn yêu cầu sau khi đổi mô hình (#599).
- Sửa lỗi Antigravity ACP báo đã đổi mức suy luận thành công trong khi mức được yêu cầu chưa có hiệu lực.
- Sửa lỗi quá trình dọn dẹp điểm kiểm tra làm gián đoạn công việc đang chạy hoặc xóa dữ liệu vẫn cần cho Hoàn tác sau khi khởi động lại.
- Sửa lỗi agent âm thầm bỏ qua thư mục làm việc bị xung đột trong worktree được quản lý. Mixdog nay báo xung đột trước khi agent khởi chạy (#569).
- Sửa lỗi khi tiếp tục công việc, agent đang dùng mô hình dự phòng tạm chuyển về mô hình gốc dù hạn mức chưa được khôi phục.
- Sửa lỗi thanh trạng thái nằm quá xa phía trên ô nhập tin nhắn trên điện thoại và làm xê dịch cuộc trò chuyện khi đóng lại (#603, #610, thanks @Lahai-Roi).
- Sửa lỗi các mục ở thanh bên phải bị nhảy khi Ngữ cảnh làm mới trong lúc đang trả lời.
- Sửa lỗi token OAuth của Anthropic vừa làm mới đôi khi bị mất khi hai tiến trình lưu thông tin xác thực cùng lúc (#604).
- Sửa lỗi tính năng theo dõi con trỏ trên Windows dừng hoạt động khi trình hỗ trợ nhập liệu chạy với quyền quản trị thoát.
- Sửa lỗi bản cập nhật relay khiến người dùng không thể kết nối từ xa tới ứng dụng web (#597).

## v1.5.6 - 2026-12-16

Bản phát hành này bổ sung hỗ trợ nhiều tài khoản cho Antigravity ACP, giới thiệu chế độ GPT-6.3 Persistent và giúp điều hướng các cuộc trò chuyện dài dễ dàng hơn.

### Tính năng mới

- **Tài khoản Antigravity ACP** — Bổ sung nhiều tài khoản Google, theo dõi mức dùng theo từng tài khoản và hai chế độ chuyển tự động: “Chuyển khi chạm giới hạn” và “Còn nhiều hạn mức nhất trước” (#512).
- **Chọn tài khoản** — Bổ sung chọn tài khoản theo từng mô hình và giới hạn mức dùng theo từng tài khoản. Khi tài khoản đã ghim hoặc được chọn thủ công chạm giới hạn, công việc sẽ dừng tại đó thay vì chuyển tài khoản.
- **Chế độ GPT-6.3 Persistent** — Bổ sung mức suy luận ∞ và `/persistent` cho OpenAI API cùng các mô hình đủ điều kiện thuộc gói đăng ký ChatGPT (#563).
- **Chuyển mô hình dự phòng tự động** — Bổ sung tự động bàn giao sang mô hình dự phòng khi agent ACP chạm hạn mức giữa tác vụ. Các phiên mới cũng dùng mô hình dự phòng cho đến khi hạn mức được đặt lại (#510).
- **Quản lý mô hình** — Bổ sung mục yêu thích, tùy chọn hiện/ẩn cho mô hình ACP và bốn mức suy luận cho DeepSeek (#545, #532, thanks @Lahai-Roi).
- **Chọn mô hình cho agent** — Bổ sung khả năng nêu tên một mô hình trong cuộc trò chuyện để agent tiếp tục dùng mô hình đó cho đến khi bạn yêu cầu mô hình khác.
- **Tìm kiếm trong cuộc trò chuyện và dấu thời gian** — Bổ sung `Ctrl+F` (`Cmd+F` trên macOS) để tìm trong các tin nhắn đã tải, cùng dấu thời gian và nút “Sao chép” trên máy tính và điện thoại (#532, #546, #560, thanks @Lahai-Roi).
- **Menu gửi** — Bổ sung “Chèn ngay” và “Chạy sau tác vụ này” khi nhấn giữ hoặc nhấp chuột phải vào nút Gửi trong lúc đang trả lời.
- **Giao diện màu** — Bổ sung 15 giao diện cho chế độ sáng và tối, cùng thiết lập `reply-bold` để chỉnh màu chữ đậm trong câu trả lời (#561).
- **Liên kết phiên** — Bổ sung Sao chép › Liên kết phiên để mở cuộc trò chuyện từ ứng dụng khác qua `mixdog://session/<id>`, kể cả trong Linux AppImage (#519).
- **Nội dung trực quan của agent phụ** — Bổ sung thẻ trong cuộc trò chuyện chính để mở lại các nội dung trực quan do agent phụ tạo.
- **Đọc chính tả** — Bổ sung từ vựng cho tên riêng và thuật ngữ chuyên môn, dạng sóng trên nút Gửi và nút “Hủy bản ghi âm” riêng (#551).
- **Thay đổi cài đặt qua trò chuyện** — Bổ sung điều khiển trong cuộc trò chuyện cho thông báo, từ vựng đọc chính tả, màn hình khởi động, thẻ phiên, gợi ý tin nhắn tiếp theo, bộ đệm cuộn terminal và tự động dọn.
- **Quản lý tác vụ** — Bổ sung lịch biểu cron tùy chỉnh, tự động dọn các lệnh và agent đã xong, cùng tùy chọn chỉ chạy kỹ năng khi được yêu cầu rõ ràng (#530, #547, #335, #534).
- **Tạo phương tiện** — Bổ sung điều khiển phóng to cho Dreamina CLI 1.5.2 và tạo ảnh nền trong suốt qua Nano Banana 3 API.

### Thay đổi

- Thay đổi để agent dùng Explore cho các cuộc điều tra diện rộng và chỉ đọc thêm ngữ cảnh còn thiếu. Các tìm kiếm lớn giờ hiển thị một đoạn mẫu cho mỗi tệp kèm các số dòng khớp.
- Điều chỉnh hướng dẫn cho agent gọn hơn, bật chỉnh sửa theo số dòng trên các mô hình hỗ trợ và mở rộng bộ nhớ đệm prompt Claude 1 giờ sang cả agent phụ.
- Thay đổi để agent chạy Git và `gh` qua shell, còn worktree được quản lý bằng `worktree`. Hãy đăng nhập GitHub trên PC bằng `gh auth login`.
- Thay đổi cách khớp công cụ trong hook: thay `git` và `github` bằng `shell` hoặc `worktree`. Tắt Git trong cài đặt không chặn các lệnh Git hoặc `gh` chạy trong shell.
- Điều chỉnh khởi động và chuyển phiên để mở cuộc trò chuyện nhanh hơn, đồng thời giảm bộ nhớ cho các cuộc trò chuyện dài và khung xem không hoạt động.
- Điều chỉnh cỡ chữ mặc định của câu trả lời và ô nhập lên 15px. Câu trả lời phát trực tuyến và thẻ công cụ giữ nguyên vị trí đọc khi dài ra và hiển thị số lượt gọi công cụ theo thời gian thực.
- Thay đổi bảng bên để tách danh sách tệp khỏi phần diff từng tệp và hỏi xác nhận trước khi mở tệp bằng ứng dụng ngoài.
- Thay đổi cách hiển thị tốc độ đầu ra và tách mức dùng cho tóm tắt khỏi mức dùng trò chuyện. `/doctor` giờ kiểm tra mô hình và tài khoản hiện tại, đồng thời đánh dấu các mục không thể chạy kiểm tra.
- Thay đổi việc tạo tiêu đề phiên và các lượt kiểm tra định kỳ của Maintainer sang dùng mô hình dự phòng bạn đã cấu hình khi mô hình chính chạm hạn mức.
- Thay đổi chế độ “Tự động” khi tạo phương tiện sang dùng lại trình tạo gần nhất cho từng loại phương tiện nếu không có mô hình nào được ghim. Nếu xóa nền thất bại, bạn vẫn nhận được ảnh đã tạo kèm lý do.
- Điều chỉnh truyền dữ liệu trên điện thoại để gửi tệp nhanh hơn và tiếp tục các lượt tải xuống cũng như phát lại phương tiện bị gián đoạn sau khi kết nối lại.

### Sửa lỗi

- Sửa lỗi Hoàn tác xóa tệp sau khi chỉ đổi chữ hoa/thường tên tệp trong thư mục không phân biệt chữ hoa/thường. Nay Hoàn tác giữ nguyên tệp và giải thích lý do.
- Sửa lỗi các lượt tiếp tục lên lịch thủ công không chạy khi tắt tự động tiếp tục. Cũng sửa lỗi điều khiển trên điện thoại lên lịch, hủy hoặc tiếp tục trên mô hình khác ở nhầm cuộc trò chuyện.
- Sửa lỗi bộ nhớ và tìm kiếm vẫn không khả dụng sau khi cơ sở dữ liệu của chúng dừng đột ngột.
- Sửa lỗi phân tích mã bỏ sót các chỉnh sửa chưa lưu trong trình chỉnh sửa đang mở sau khi kết nối lại.
- Sửa lỗi ứng dụng bị đứng, kẹt chuyển phiên và các thẻ hiển thị cuộc trò chuyện trước đó khi nhiều agent đang chạy (#564).
- Sửa lỗi xuất hiện khoảng trắng và mất vị trí cuộn khi cuộn nhanh qua cuộc trò chuyện dài. Cũng sửa lỗi ô nhập lặp đi lặp lại việc đổi kích thước đến khi ứng dụng sập (#536).
- Sửa lỗi tin nhắn đang chờ ẩn sau ô nhập và số lượt gọi công cụ hiện có biến mất khi có lệnh gọi mới.
- Sửa lỗi agent vẫn tiếp tục làm việc, hủy câu hỏi hoặc trả lời hai lần trong lúc chờ bạn trả lời hay phê duyệt (#535).
- Sửa lỗi câu trả lời hiện như đã xong trong khi agent nền vẫn đang chạy. Cũng sửa lỗi bot từ chối chỉ dẫn trực tiếp của bạn trong quá trình bàn giao (#553).
- Sửa lỗi agent phụ gửi trùng báo cáo và bỏ sót ảnh đính kèm trong tin nhắn gửi giữa lúc đang trả lời.
- Sửa lỗi các lần thử lại của Claude làm đứng agent sau khi nén. Cũng sửa lỗi nén thất bại thay vì chuyển mô hình khi mô hình tóm tắt chạm hạn mức (#550).
- Sửa lỗi mất giới hạn ngữ cảnh tùy chỉnh sau khi đổi mô hình. Cũng sửa lỗi hạn mức của một mô hình chặn các mô hình không liên quan trên cùng tài khoản (#562, #548).
- Sửa lỗi Antigravity làm mất mức suy luận đã lưu, hiển thị mô hình cũ sau khi đổi tài khoản và cài đặt thất bại trên Windows (#566).
- Sửa lỗi Antigravity xóa mất hiển thị mức dùng ngữ cảnh khi gọi công cụ và bỏ sót tin nhắn gần đây khi tóm tắt cuộc trò chuyện dài.
- Sửa lỗi `gpt-6.3-astra` không nhận ảnh khi dùng gói đăng ký ChatGPT (#559).
- Sửa lỗi script Windows thất bại trong đường dẫn có dấu cách, thiết lập worktree không khởi chạy được `npm` và terminal mở sai kích thước (#565).
- Sửa lỗi tác vụ Dreamina chờ vô tận phía sau các yêu cầu trước đó. Sau khi khởi động lại, Mixdog nay tiếp tục kiểm tra kết quả của các tác vụ đã thanh toán.
- Sửa lỗi thao tác trình duyệt thất bại sau khi trang thay đổi hoặc dùng hình ảnh cũ của cửa sổ Chrome bị che khuất. Cũng sửa lỗi thẻ Visualize tự chuyển bất ngờ hoặc để trống sau khi kết nối lại (#531, #533, #554).
- Sửa lỗi kết nối điện thoại chậm và chia sẻ màn hình PC kết thúc trước khi hiện video. Cũng sửa lỗi nút điều khiển chồng chéo, danh sách Studio bị cắt và thiếu hình thu nhỏ GIF, WebP (#557, #556, #552).

## v1.5.5 - 2026-12-09

Bản phát hành này bổ sung tính năng chỉnh sửa Goal ngay trong cuộc trò chuyện, ổn định thao tác cuộn bản ghi hội thoại, đồng thời sửa lỗi thẻ câu hỏi đang chờ trả lời và lỗi không xóa được worktree dùng chung.

### Tính năng mới

- **Chỉnh sửa Goal trong cuộc trò chuyện** — Bổ sung `revise` vào công cụ `goal` để agent có thể thay đổi Goal đang hoạt động khi bạn yêu cầu (#495, thanks @moooohung).

### Thay đổi

- Thay đổi cách hiển thị bản ghi hội thoại để vị trí đọc của bạn giữ ổn định hơn khi cuộn, thay đổi kích thước cửa sổ hoặc mở rộng các hàng công cụ.
- Thay đổi các agent ACP để tự động tiếp tục trả lời sau khi chạm giới hạn đầu ra và thử lại một lần khi gặp phản hồi từ chối.
- Thay đổi cơ chế nén để chỉ cắt bớt các kết quả `read` và `grep` cũ trước đối với những cuộc trò chuyện vượt quá ngữ cảnh của mọi mô hình.
- Thay đổi Cài đặt › Quản lý mô hình để hiển thị trạng thái đang tải hoặc thất bại thay vì số 0 trong lúc tải danh sách mô hình.
- Điều chỉnh tính năng tìm kiếm, trình khám phá, phát trực tuyến và theo dõi không gian làm việc để tiêu thụ ít CPU và bộ nhớ hơn.
- Thay đổi màn hình cảm ứng để hiển thị Sao chép và Hoàn tác bên dưới tin nhắn của bạn dưới dạng các biểu tượng riêng biệt thay vì menu ⋯.
- Điều chỉnh khoảng trống bên dưới tin nhắn của bạn để hai biểu tượng Sao chép và Hoàn tác không còn chạm vào phản hồi ở dưới.
- Thay đổi agent để trả lời tin nhắn bạn gửi giữa chừng khi đang làm việc trước khi quay lại chờ tác vụ nền.
- Thay đổi cơ chế nén để giữ lại mục lục các tệp và tìm kiếm mà agent vừa duyệt gần đây, giúp agent không mất phương hướng sau khi nén.
- Thay đổi cơ chế nén tự động để dừng trong phần còn lại của lượt kèm thông báo và yêu cầu agent kết thúc rồi trả lời bằng những gì đang có khi quá trình nén lặp lại ba lần mà không có chỉnh sửa hay phản hồi nào ở giữa.
- Thay đổi các câu trả lời bằng ngôn ngữ khác tiếng Anh để giữ nguyên những từ mượn mà người nói ngôn ngữ đó thường dùng thay vì thay bằng từ bản địa.

### Sửa lỗi

- Sửa lỗi thẻ câu hỏi vẫn đang chờ câu trả lời bị thu gọn như đã đóng khi lượt của nó kết thúc (#523).
- Sửa lỗi worktree từng được các phiên dùng chung trong một lượt chạy trước không thể xóa sau khi tất cả các phiên đã rời khỏi (#526).
- Sửa lỗi phiên ACP bị thay thế bằng một phiên mới kèm bản tóm tắt cuộc trò chuyện mà không có thông báo nào (#527).
- Sửa lỗi các nhà cung cấp dùng chung một giới hạn không cộng dồn mức dùng với nhau, và giới hạn 7D của Antigravity tính cả các mô hình Argon.
- Sửa lỗi phiên lập trình có các lượt chạy công cụ đang thu gọn bị nhảy xuống cuối khi mở, và các bảng agent phụ bị nhấp nháy trước khi sẵn sàng.
- Sửa lỗi thử lại một lượt chạy lịch biểu hoặc webhook thất bại lại biến nó thành một tin nhắn nhập thông thường.
- Sửa lỗi các máy chủ MCP stdio không khởi động được hoặc đã thoát chỉ hiển thị `transport closed` mà không nêu lý do.
- Sửa lỗi các thay đổi bên trong submodule Git và `.git/info/attributes` không đi tới được không gian làm việc.
- Sửa lỗi gợi ý tin nhắn tiếp theo đề xuất định dạng Markdown hoặc các thông báo của trợ lý.
- Sửa lỗi nút gửi trên điện thoại không chạm tới mép phải của ô nhập trong khi một lượt đang chạy.
- Sửa lỗi dấu tích đã đọc bên dưới tin nhắn đã gửi nằm cách xa nút sao chép trên điện thoại.
- Sửa lỗi giới hạn lượt trao đổi qua lại giữa một bot với agent khác không đặt lại từ đầu khi chính bạn gửi tin nhắn cho bot (#529).
- Sửa lỗi phần phân tích chi tiết của bảng Ngữ cảnh bị nhấp nháy mỗi khi chỉ số ngữ cảnh cập nhật.
- Sửa lỗi chế độ một tab vẫn ở lại Studio khi bạn quay về qua nút Phiên, và nút Quay lại bỏ qua phiên bạn vừa xem.
- Sửa lỗi tìm kiếm bị dừng do giới hạn thời gian đôi khi không nêu tên tệp nơi nó dừng lại.
- Sửa lỗi quá trình tắt ứng dụng đôi khi vẫn để lại một tiến trình kiểm tra CLI của agent đang chạy.
- Sửa lỗi các phiên bị nhảy hoặc giật khi chuyển giữa các danh mục trong thanh bên Phiên, giúp các hàng giờ trượt mượt vào vị trí mới mà không làm xê dịch danh sách khi bạn đang cuộn.
- Sửa lỗi bản ghi hội thoại bị nhảy hoặc xô lệch bố cục trong khi một phiên đang tải xong.
- Sửa lỗi danh sách mô hình Dreamina bị kẹt hoặc mất các mô hình đã tải trong lúc tải, và thao tác kiểm tra giá tín dụng trong Studio đôi khi tải mãi không dừng thay vì hết thời gian chờ.
- Sửa lỗi các phiên ACP tính sai mức dùng ngữ cảnh qua các bước công cụ và nén sớm hơn giới hạn đã cấu hình.
- Sửa lỗi chỉnh sửa một lịch biểu dùng biểu thức cron tùy chỉnh rồi lưu lại khiến nó bị thay bằng hằng ngày lúc 09:00 (#530).
- Sửa lỗi phiên ACP bị thay thế và tóm tắt cuộc trò chuyện sau khi thay đổi cài đặt hoặc kỹ năng ngay sau một lần nén thủ công (#527).
- Sửa lỗi nút Kết nối lại của Dreamina không đăng nhập lại khi phiên đăng nhập đã lưu hết hạn.
- Sửa lỗi ô nhập, dock bên và bảng phiên bị xê dịch trong khi một khung chuyển sang phiên khác.
- Sửa lỗi bản cập nhật tự động của runtime mô hình cục bộ có thể bị kẹt ở mức 99% thay vì chuyển sang runtime mới nếu hoàn tất đúng lúc một yêu cầu mô hình cục bộ đang kết thúc, khiến việc cập nhật thủ công, cài đặt và hoàn nguyên bị chặn.
- Sửa lỗi các máy chủ MCP, terminal và các chương trình khác trên macOS đôi khi bị treo lúc khởi động khi có nhiều chương trình cùng khởi chạy đồng thời.
- Sửa lỗi bộ nhớ không khởi động được trên Windows khi hệ thống đã dành riêng các cổng mà bộ nhớ thử dùng đầu tiên.

## v1.5.4 - 2026-12-07

Bản phát hành này bổ sung tính năng Hoàn tác để đưa cuộc trò chuyện cùng các thay đổi tệp quay lại thời điểm của một tin nhắn, bổ sung nhà cung cấp StepFun, đồng thời sửa lỗi daemon bị sập khi xử lý văn bản tiếng Hàn và lỗi bản ghi hội thoại bị nhảy.

### Tính năng mới

- **Hoàn tác** — Bổ sung tùy chọn Hoàn tác vào menu của tin nhắn đã gửi để đưa cuộc trò chuyện quay lại thời điểm đó và khôi phục các tệp đã thay đổi sau đó (#485).
- **Bắt buộc khôi phục tệp chỉnh sửa thủ công** — Bổ sung tùy chọn khôi phục cả các tệp bạn đã chỉnh sửa thủ công khi Hoàn tác, kèm nút Áp dụng lại để khôi phục các chỉnh sửa đó.
- **Nhà cung cấp StepFun** — Bổ sung StepFun dưới dạng nhà cung cấp dùng khóa API, hỗ trợ hiển thị mức dùng Step Plan cho cả khu vực toàn cầu và Trung Quốc (#497, cảm ơn @moooohung).

### Thay đổi

- Thay đổi nút Nén để luôn tóm tắt bất kể độ dài cuộc trò chuyện, và mỗi lần nén chỉ gửi một yêu cầu mô hình duy nhất.
- Thay đổi các thông báo, thông báo nổi và thông báo lỗi để hiển thị bằng ngôn ngữ của bạn thay vì tiếng Anh gốc, với nội dung gốc vẫn có thể xem trong phần chi tiết.
- Thay đổi yêu cầu phê duyệt trình duyệt để chỉ xuất hiện khi một nút xác nhận thanh toán hoặc đơn hàng, áp dụng cùng một quy tắc trên điện thoại và PC.
- Thay đổi các lệnh gọi công cụ bị mất kết quả do sự cố sập để hiển thị là Bị gián đoạn thay vì chạy mãi không dừng (#484, cảm ơn @22nsuk).
- Thay đổi bảng phiên để tự nhường chỗ trên các cửa sổ hẹp thay vì che khuất cuộc trò chuyện.
- Thay đổi tài liệu Office được tạo từ HTML để không lưu các hình ảnh xem trước trang trong thư mục của tài liệu (#338).
- Gỡ bỏ nút dọn gọn khỏi thanh phiên vì danh sách giờ đây tự động sắp xếp gọn gàng.
- Điều chỉnh các nút trên tin nhắn đã gửi nằm gọn trên một dòng và cải thiện thời gian khởi động ứng dụng.

### Sửa lỗi

- Sửa lỗi daemon bị sập và làm mất công việc của mọi phiên đang mở khi agent khám phá xử lý văn bản tiếng Hàn (#516, #517).
- Sửa lỗi bản ghi hội thoại bị nhảy khi câu trả lời đang được tạo, khi một lượt kết thúc hoặc khi mở rộng một hàng công cụ ở cuối cuộc trò chuyện.
- Sửa lỗi thư mục dự án vẫn bị khóa sau khi lưu trữ các phiên và gỡ bỏ dự án, buộc phải khởi động lại mới có thể đổi tên (#518).
- Sửa lỗi bảng `@` và `/` không mở ra sau tin nhắn đầu tiên của cuộc trò chuyện mới cho đến khi nhấp lại vào ô nhập.
- Sửa lỗi Sao chép phản hồi chỉ sao chép khối cuối cùng của câu trả lời nhiều khối (#501).
- Sửa lỗi một số cuộc trò chuyện trong phòng bot hiển thị màn hình trắng.
- Sửa lỗi phản hồi của các bot Antigravity hiển thị thành tin nhắn trống trong phòng nhóm (#503).
- Sửa lỗi Mixy đôi khi biến mất khỏi thanh bên sau khi cuộc trò chuyện của mình được nén (#511).
- Sửa lỗi các agent Antigravity khởi động chậm trên ổ cứng và thất bại với lỗi `it did not answer initialize within 60 s` sau khi nén (#500).
- Sửa lỗi nhà cung cấp Gemini tích hợp sẵn giới hạn các mô hình Gemini 4 ở mức ngữ cảnh 256.000 token thay vì cửa sổ do API báo cáo (#505).
- Sửa lỗi không thể điều chỉnh chiều cao bảng bên khi gắn ở phía dưới (#514).
- Sửa lỗi danh sách agent hiển thị Ultrafast dù đã chọn Fast sau khi chuyển đổi tài khoản OpenAI (#515).
- Sửa lỗi `setup` trả về `effortAuto: true` cho các mô hình không hỗ trợ suy luận tự động, chẳng hạn như Grok 4.7 và Gemini 4 Carbon (#504).
- Sửa lỗi `setup` thất bại khi tạo, lưu hoặc xóa quy trình với lỗi `operation id is required` (#520).
- Sửa lỗi tạo phiên ở chế độ `worktree` bằng công cụ `session` thất bại với lỗi `InvalidParams` (#509).
- Sửa lỗi lệnh `visualize open` của agent phụ báo thành công nhưng không có thẻ nào xuất hiện trong bảng bên (#498).
- Sửa lỗi bản xem trước trong Cài đặt › Hiển thị › Ô nhập không khớp với bố cục hiện tại (#507).
- Sửa lỗi lưu mô hình cho Explore khi đang tắt không lưu lại gì, và lỗi kiểm tra thất bại của nhà cung cấp tùy chỉnh bị hiển thị hai lần.
- Sửa lỗi thêm địa chỉ trình kết nối không thể truy cập làm hộp thoại tự đóng mà không báo gì; lý do giờ đây được hiển thị trước khi thêm.
- Sửa lỗi danh sách Thiết bị đã kết nối vẫn giữ ở mức 0 sau khi phê duyệt một thiết bị cho đến khi kết nối lại (#490).
- Sửa lỗi bảng mức dùng gói đăng ký bị vỡ bố cục hoặc cuộn ngang trên điện thoại và cửa sổ hẹp (#492).
- Đã sửa lỗi không mở lại được bản xem trước từ cuộc trò chuyện trong ứng dụng điện thoại, và thao tác chuyển hoặc đóng thẻ trên điện thoại không đến được PC.
- Sửa lỗi tổng số trong chế độ xem chi tiết Ngữ cảnh không khớp với mức dùng thực tế đo được (#488).
- Sửa lỗi con số ngữ cảnh tăng lên ngay sau khi nén mặc dù cuộc trò chuyện đã ngắn hơn.
- Sửa lỗi hình ảnh được dán bị ghi nhận dưới tên tệp khác với chú thích của nó (#487).
- Sửa lỗi khóa API hoặc bí mật ngắn che khuất các từ thông thường trong thông báo lỗi của nhà cung cấp (#479).
- Sửa lỗi cài đặt số token đầu ra tối đa của nhà cung cấp tùy chỉnh không được gửi theo yêu cầu, và các agent không tìm thấy nhà cung cấp theo tên bạn đã đặt.
- Sửa lỗi ứng dụng không khởi động được lõi khi vẫn còn bản ghi lượt chạy cũ (#478).

### Khác

- Cập nhật runtime llama.cpp đi kèm để hỗ trợ Qwen4-35B-A3B (#491).
- Cập nhật các gói phụ thuộc có cảnh báo bảo mật, bao gồm `dompurify`, `ws`, `electron` và `vite` (#470, #471, #472, #473, #474).

## v1.5.3 - 2026-12-03

Bản phát hành này bổ sung trình kết nối Dreamina, mở rộng Studio với tính năng chỉnh sửa hình ảnh và video, bổ sung tính năng trích dẫn câu trả lời kèm trò chuyện phụ và gợi ý tin nhắn tiếp theo, đồng thời làm mới giao diện di động cùng với cải thiện khả năng cô lập Antigravity, nén ngữ cảnh và độ tin cậy của phương tiện.

### Tính năng mới

- **Mở rộng Studio và công cụ phương tiện** — Bổ sung tính năng chỉnh sửa hình ảnh và video, chế độ xem Studio chia đôi cùng bảng thư viện, tiến trình trực tiếp xuyên suốt các lần khởi động lại và các hành động công cụ `media` tương ứng.
- **Trình kết nối Dreamina** — Bổ sung Dreamina trong Tiện ích mở rộng › Trình kết nối để tạo và chỉnh sửa hình ảnh, video và âm thanh trong Studio cũng như công cụ `media`.
- **Trích dẫn và trò chuyện phụ** — Bổ sung menu chọn văn bản trong câu trả lời để trích dẫn các đoạn dưới dạng khối có thể xóa hoặc đặt câu hỏi tiếp theo trong cuộc trò chuyện phụ `/btw` (#346).
- **Gợi ý tin nhắn tiếp theo** — Bổ sung tùy chọn gợi ý trong ô soạn tin sau mỗi câu trả lời tại Cài đặt › Hiển thị › Cuộc trò chuyện, có thể chấp nhận bằng phím Tab hoặc mũi tên phải (#443).
- **Webhook Telegram** — Bổ sung loại webhook `telegram` tự xác minh tiêu đề `X-Telegram-Bot-Api-Secret-Token` mà không để lộ bí mật cho các lượt chạy (#464).
- **Dán hình ảnh từ bảng nhớ tạm trên Android** — Bổ sung khả năng dán hình ảnh từ bảng nhớ tạm qua bàn phím Android và menu thêm của ô soạn tin.

### Thay đổi

- Thay đổi các menu di động, Cài đặt, màn hình lệnh và Studio sang sử dụng trang trượt dưới đáy, điều hướng Cài đặt hai cấp, bảng toàn màn hình và bố cục theo vùng an toàn.
- Thay đổi các cuộc trò chuyện được tiếp tục để bắt đầu lượt đầu tiên mà không cần chờ máy chủ MCP kết nối; các lệnh gọi tới máy chủ đang kết nối sẽ chờ và thử lại gọn gàng.
- Thay đổi các phiên Antigravity sang chạy trong các tiến trình máy chủ tách biệt và làm ấm sẵn một máy chủ dự phòng cho các tác vụ mới, giúp giảm thời gian chờ khởi động và tiến trình còn sót lại.
- Thay đổi tính năng đọc chính tả bằng giọng nói để sử dụng thư mục, tệp và các thuật ngữ gần đây của phiên làm ngữ cảnh, đồng thời lọc bỏ tiếng ồn không phải lời nói và các vòng lặp lặp lại.
- Thay đổi các tệp cục bộ vượt quá kích thước sang đính kèm theo đường dẫn để AI có thể đọc trực tiếp từ ổ đĩa thay vì báo lỗi kích thước (#463).
- Thay đổi cách đếm token GPT trong chế độ xem Ngữ cảnh sang sử dụng bộ từ vựng tokenizer đã công bố và hiển thị thành một tổng số duy nhất.
- Bổ sung các trường `provider` và `model` hiện tại của phiên vào dữ liệu payload của hook `PreToolUse` (#332).
- Điều chỉnh bố cục máy tính, Cài đặt, hộp thoại, trình chỉnh sửa tuyến, các menu mô hình Studio và bản dịch 11 ngôn ngữ để màn hình hẹp gọn gàng hơn và thông báo rõ ràng hơn.

### Sửa lỗi

- Sửa lỗi nhập mật khẩu và cookie từ Chrome 157+ trên Windows thất bại với một lỗi nâng quyền chung duy nhất bằng cách cập nhật trình hỗ trợ và tách riêng các thông báo khi nâng quyền thất bại (#468).
- Sửa lỗi phê duyệt trình duyệt đồng thời xuất hiện dưới dạng thẻ công cụ `approval requested by hook` bị trùng lặp, và các yêu cầu phê duyệt ACP bên ngoài bị mất tên agent hoặc quy tắc chấp thuận chỉ áp dụng dài hạn.
- Sửa lỗi kiểm tra hạn mức Antigravity khởi chạy các tiến trình CLI chạy nền khi đang rảnh; mức sử dụng giờ đây chỉ truy vấn máy chủ chính thức đang chạy khi có phiên hoạt động (#461).
- Sửa lỗi nén ACP làm mất phiên hoặc mất kết quả tìm kiếm của công cụ khi gặp sự cố; bản tóm tắt giờ đây được lưu nguyên tử và giữ kết quả công cụ đầy đủ hơn.
- Sửa lỗi tạo hình ảnh Gemini và tải xuống phương tiện thất bại với lỗi HTTP/2 và thông báo `fetch failed` không rõ ràng.
- Sửa lỗi các kỹ năng không có điều kiện kích hoạt `when_to_use` bị bỏ sót phần mô tả, đồng thời gỡ bỏ giới hạn hiển thị 80 kỹ năng (#459).
- Sửa lỗi danh sách mô hình ChatGPT không theo kịp các mô hình mới phát hành.
- Sửa lỗi bản ghi hội thoại bị nhảy khi kéo thanh cuộn hoặc chọn văn bản, và hiển thị chớp nhoáng phía trên một khoảng trống khi chuyển lại về một phiên.
- Sửa lỗi cuộn bản ghi hội thoại có chứa bảng khiến bộ nhớ trang trên máy tính tăng đều đặn.
- Sửa lỗi cửa sổ không phản hồi hoặc trình kết xuất bị hệ thống kết thúc vẫn giữ màn hình trắng bằng cách nhắc tải lại và thêm hành động tải lại giao diện vào khay hệ thống.
- Sửa lỗi các trang trực quan hóa vẫn bị ẩn trong khi chờ bạn nhập liệu và hình ảnh được chèn bằng tập lệnh không tải được trên ứng dụng điện thoại.
- Sửa lỗi Cài đặt trên điện thoại giữ kẹt tiêu điểm bàn phím thay vì lùi lại gọn gàng khi nhấn Escape.
- Sửa lỗi khởi động bộ nhớ trên Windows bị treo nhiều phút khi hệ điều hành dành riêng các cổng trong phạm vi quét.
- Sửa lỗi thẻ `<br>` từ câu trả lời của mô hình xuất hiện nguyên văn trong tiêu đề phiên được tạo tự động.
- Sửa lỗi không thể kéo các phiên trong mục Cần bạn xử lý hoặc Đang làm việc vào mục Yêu thích hoặc thư mục dự án trên thanh bên.
- Sửa lỗi bộ chọn mô hình mở ra khi mô hình đang chọn bị cuộn khuất khỏi tầm nhìn và nhấp chuột giữa làm trượt danh sách.
- Sửa lỗi không mở được bản xem trước đối với tệp do agent chỉnh sửa bên ngoài thư mục dự án, đồng thời chuyển các thông báo thiếu tệp và lỗi xem trước sang bên cạnh bảng.
- Sửa lỗi chỉ báo đang nhập trong cuộc trò chuyện với bot không đi theo câu trả lời cuối cùng của lượt.
- Sửa lỗi các agent đang hoàn tất hiển thị thoáng qua trạng thái `unknown` trước khi ổn định.
- Sửa lỗi các nút biểu tượng trên di động bị kẹt trạng thái tô sáng khi di chuột, nút `+` của ngăn kéo bị cắt trên điện thoại màn hình hẹp và các hàng trong Cài đặt không xuống dòng.
- Sửa lỗi bảng lệnh bị cắt ở phía dưới các cửa sổ máy tính hẹp và gỡ bỏ nút làm mới bị trùng phía trên các tài khoản Antigravity ACP đã kết nối.
- Sửa lỗi khi vượt quá ngân sách tệp đính kèm lại cắt bỏ quá nhiều tệp đính kèm trước đó thay vì thu gọn chúng thành tham chiếu một cách gọn gàng.
- Sửa lỗi danh sách Kỹ năng của tôi khi trống lại lặp lại nút thêm thay vì hiển thị thông báo trạng thái trống.
- Sửa lỗi các câu hỏi và lượt bàn giao Antigravity kéo dài trông như đã được trả lời; thẻ giờ đây vẫn mở cho đến khi bạn trả lời.
- Sửa lỗi các phiên lập trình thông thường yêu cầu phê duyệt cho mọi lệnh gọi công cụ Antigravity chưa được phân loại.

## v1.5.2 - 2026-12-01

Bản phát hành này chia sẻ thứ tự thanh bên Phiên giữa máy tính và điện thoại, đồng thời sửa lỗi xem màn hình trên điện thoại, lỗi đăng nhập trình kết nối và lỗi danh sách agent bị trống.

### Thay đổi

- Thay đổi thứ tự các mục và thư mục dự án trong thanh bên Phiên để chia sẻ giữa máy tính và điện thoại, đồng thời giờ đây có thể di chuyển các mục lên trên hoặc xuống dưới các dự án (#426).

### Sửa lỗi

- Sửa lỗi xem màn hình một thẻ trình duyệt trên điện thoại làm ngắt kết nối máy tính, khiến màn hình không bao giờ hiển thị (#445).
- Sửa lỗi đăng nhập vào các trình kết nối như Capacities bị từ chối với `invalid_scope` (#444).
- Sửa lỗi danh sách Agent trong Quy trình bị trống khi chỉ dẫn của các agent quá dài (#446).
- Sửa lỗi xóa thẻ tệp đính kèm làm gộp các khoảng trắng liên tiếp trong tin nhắn đang nhập (#447, cảm ơn @22nsuk).
- Sửa lỗi câu trả lời của OpenAI bị cắt ngang khi bắt đầu ngay trước giới hạn 60 phút của kết nối (#449).
- Sửa lỗi `/resume` trong terminal không mở cuộc trò chuyện đã chọn và việc thoát terminal mất hơn 2,5 giây (#452).
- Sửa lỗi các tùy chọn của thanh Mức dùng, như phần trăm và số ô, bị đặt lại về mặc định sau khi khởi động lại ứng dụng máy tính (#451).
- Sửa lỗi mọi lượt tìm kiếm web đều thất bại khi được định tuyến tới Antigravity (#453).
- Sửa lỗi Antigravity hiển thị "Không có mô hình" đối với tài khoản Google chỉ có các mô hình Gemini (#454).
- Sửa lỗi các mô hình OpenAI API như GPT-6.2 Sol và GPT-6.2 Astra không xuất hiện trong danh sách mô hình (#457).
- Sửa lỗi tin nhắn gửi từ điện thoại không được gửi đi cho đến khi bạn quay lại ứng dụng nếu bạn rời khỏi ứng dụng ngay sau khi gửi (#427).
- Sửa lỗi nhánh hiển thị cho một dự án trên máy Mac vẫn giữ nguyên nhánh cũ sau hai lần chuyển nhánh liên tiếp nhanh chóng.
- Sửa lỗi nút micro biến mất khỏi ô nhập tin nhắn trên máy tính và điện thoại sau khi cập nhật đối với những người đã cài đặt tính năng phiên âm giọng nói trước đó.
- Sửa lỗi thay đổi của một lượt hiển thị lỗi thay vì diff đối với tệp được chỉnh sửa bên ngoài thư mục dự án.
- Sửa lỗi máy Mac bị treo hàng chục giây khi chuyển đổi hoặc xem trước nhiều tài liệu Office cùng lúc.
- Sửa lỗi trạng thái công cụ đang chạy làm mất thông tin mà một công cụ đã báo cáo khi lệnh gọi công cụ tiếp theo bắt đầu.
- Sửa lỗi ứng dụng iOS không được cập nhật cùng với 1.5.1; bản dựng TestFlight giờ đây khớp với ứng dụng Android.

## v1.5.1 - 2026-11-30

### Thay đổi

- Lỗi giờ đây hiển thị tiêu đề ngắn gọn cùng bước tiếp theo, còn nội dung gốc nằm trong "Hiện chi tiết"; các trạng thái tạm thời không còn hiển thị như lỗi nữa.
- Cải thiện tổng thể hiệu quả và giảm tỷ lệ lỗi của các công cụ tích hợp sẵn.
- Tìm kiếm tệp và tra cứu cấu trúc mã nguồn nhanh hơn trong các thư mục lớn.
- Thêm tùy chọn "Hiện phần trăm trên thanh" trong menu Mức dùng; khi bật, phần trăm mức dùng của khoảng thời gian dài nhất được hiển thị bằng số bên dưới vạch của từng nhà cung cấp trên thanh (#441).
- Điều chỉnh các tiêu đề trong câu trả lời nhỏ và nhẹ hơn để tiêu đề mục không còn lấn át phần văn bản xung quanh.

### Sửa lỗi

- Sửa lỗi tóm tắt cuộc trò chuyện và dọn dẹp bộ nhớ bị thất bại khi các nhà cung cấp chỉ được kết nối bằng đăng nhập; các phiên Antigravity bị dừng lại ở bản tóm tắt đầu tiên (#429, #431).
- Sửa lỗi nhấn Shift+Enter khi đang nhập tiếng Hàn làm chuyển ký tự cuối xuống dòng tiếp theo và thêm một dòng trống thừa (#425).
- Sửa lỗi các lệnh shell giữ phiên trong hàng chục phút trên Windows khi PowerShell không khởi động; giới hạn thời gian của lệnh gọi giờ đây áp dụng cho cả bước khởi động, và bản PowerShell 7 đã cài đặt được ưu tiên hơn bản Store (#428).
- Sửa lỗi công tắc Git và GitHub báo thiếu Git trên Windows dù bảng Git đã tìm thấy; giờ đây công tắc, danh sách công cụ và bảng Git tìm Git theo cùng một cách (#424).
- Sửa lỗi chỉ dẫn tiếp theo gửi cho một tác nhân đã xem hình ảnh bị từ chối với thông báo "0 of N images in this conversation are checked"; hình ảnh đã kiểm tra không còn bị đếm lại, và chỉ dẫn của tác nhân sẽ chờ đến khi kiểm tra xong (#432, #434).
- Sửa lỗi danh sách mô hình trong hồ sơ bot không hiển thị các mô hình Antigravity sau khi kết nối Antigravity; giờ đây danh sách cập nhật khi tác nhân sẵn sàng hoặc ngắt kết nối (#433).
- Sửa lỗi bộ máy không khởi động được sau khi cập nhật khi thư mục dữ liệu chứa junction hoặc symlink; các mục được liên kết giờ đây được giữ nguyên tại chỗ (#416).
- Sửa lỗi tin nhắn gửi trong lúc tác vụ đang chạy xuất hiện sai vị trí hoặc không hiển thị (#417).
- Sửa lỗi các yêu cầu thiết lập từ cuộc trò chuyện không đến được ứng dụng Desktop hoặc chờ rất lâu mà không có phản hồi (#418).
- Sửa lỗi các agent ACP vẫn được cài đặt và cập nhật khi khởi động dù tính năng này đang tắt (#419).
- Sửa lỗi Antigravity hiển thị đã kết nối trước khi quá trình đăng nhập Gemini hoàn tất; bước gặp lỗi giờ đây hiển thị lý do và tùy chọn thử lại (#423).
- Sửa lỗi Linux mở kết nối keyring mới mỗi lần đọc khóa, gây ra các hộp thoại yêu cầu mở khóa lặp đi lặp lại (#412; cảm ơn @115dkk về #421).
- Sửa lỗi một số chương trình shell không khởi chạy được trên Windows (#415).
- Sửa lỗi tính năng nhúng bộ nhớ (memory embedding) không chạy trên Linux (#414).
- Sửa lỗi danh sách mô hình Vertex AI luôn tải thất bại và các mô hình Gemini từ chối mức suy luận `xhigh` (#413; cảm ơn @moooohung về #422).
- Sửa lỗi các phiên bot nhận hướng dẫn báo tiến độ vốn dành cho các phiên lập trình (#410).
- Sửa lỗi bảng rộng, tiêu đề dài và liên kết tệp dài bị cắt ở mép cuộc trò chuyện; bảng rộng giờ đây có thể cuộn ngang.
- Sửa lỗi ứng dụng điện thoại báo tin nhắn đã gửi bị hết thời gian chờ sau khi quay lại từ chế độ nền.
- Sửa lỗi các phiên đã lưu trữ quá thời hạn lưu giữ không bị xóa trong khi đang có tác vụ shell chạy.
- Sửa lỗi máy chủ MCP để sót tiến trình chạy nền sau khi đã dừng.
- Sửa lỗi `mixdog exec` kết thúc với mã thoát và bản ghi khác với 1.4.5 khi bị gián đoạn.
- Sửa lỗi ứng dụng iOS không được cập nhật cùng với 1.5.0; bản dựng TestFlight giờ đây khớp với ứng dụng Android.
- Sửa lỗi danh sách mô hình OpenCode Go bị trống mà không có lý do; các mô hình đã bật trong bảng điều khiển OpenCode giờ được liệt kê, và khi không có mô hình nào khả dụng, ứng dụng sẽ hướng dẫn cần làm gì (#436).
- Sửa lỗi bộ nhớ không khởi động trên các tài khoản Windows có tên người dùng chứa ký tự không phải tiếng Anh (#437).
- Sửa lỗi các agent khác trên cùng máy chủ bị ngắt kết nối với thông báo "The agent's session was closed." khi một agent mở chậm.
- Sửa lỗi các agent Antigravity ngày càng tiêu tốn nhiều bộ nhớ trong các phiên kéo dài.
- Sửa lỗi các agent Antigravity liên tục nén cuộc trò chuyện lặp đi lặp lại trong các tác vụ dài và không bao giờ hoàn tất.
- Sửa lỗi các agent bị báo là đã hoàn tất trong khi công việc vẫn đang chạy; báo cáo giờ đây nêu rõ những gì vẫn đang chạy.
- Sửa lỗi các số và từ ngắn trong cuộc trò chuyện bị ẩn đi sau khi nhập mã đăng nhập thiết bị.
- Sửa lỗi công cụ bộ nhớ có thể xóa toàn bộ ký ức đã lưu khi nhận yêu cầu sai định dạng.
- Sửa lỗi mức sử dụng bộ nhớ của ứng dụng tăng vọt khi lịch sử hiển thị trên màn hình dài ra.
- Sửa lỗi một agent dừng với thông báo "Compact failed." lại tiếp tục thất bại mỗi khi khởi chạy lại dưới cùng một thẻ; giờ đây agent bắt đầu trong một phiên mới và thông báo lỗi nêu rõ nguyên nhân (#435).
- Sửa lỗi lịch trình không chạy vào giờ đã hẹn mà bị bỏ qua âm thầm sau khi đồng hồ PC tự động điều chỉnh; giờ đây các lần bị bỏ qua đều được ghi lại.
- Sửa lỗi cuộc trò chuyện ngừng cuộn theo câu trả lời đang được viết chỉ sau một chạm nhẹ vào con lăn chuột hoặc bàn di chuột; giờ đây việc cuộn theo chỉ dừng lại khi bạn cuộn lên trên.
- Sửa lỗi trang đăng nhập Google tự mở trong trình duyệt khi làm mới mức dùng Antigravity, chẳng hạn sau khi PC thoát chế độ ngủ (#442).
- Sửa lỗi quá trình đăng nhập Antigravity bị kẹt ở trạng thái "Đang chờ…" mà không có liên kết hay trang trình duyệt trên một số PC Windows; giờ đây cửa sổ hiển thị bước hiện tại và lý do thất bại (#440).
- Sửa lỗi Computer Use nhấp sai vị trí khi dùng các mô hình Gemini.
- Sửa lỗi các phiên Antigravity tóm tắt lại cuộc trò chuyện thêm một lần nữa ở lượt ngay sau khi nén, và tốc độ token hiển thị các con số cao bất thường.
- Sửa lỗi các dòng trong cuộc trò chuyện bị nhấp nháy hoặc xê dịch khi một agent đang làm việc: thẻ công cụ chớp tắt, thẻ câu hỏi bị nhảy sau khi trả lời (kể cả từ thiết bị khác) và các dòng chờ bị nhân đôi.
- Sửa lỗi lượt đang chờ lệnh shell hoặc tác vụ không nhận ra khi một agent khác đã hoàn tất; giờ đây quá trình chờ kết thúc ngay khi có kết quả, giống như ở bản 1.4.5.


## v1.5.0 - 2026-11-28

Xin chào tất cả mọi người yêu mến Mixdog. Tôi là Plankton, người duy trì Mixdog.

Trước hết, tôi thật lòng xin lỗi vì bản cập nhật này đã đến muộn hơn rất nhiều so với dự kiến. Chân thành cảm ơn mọi người đã chờ đợi suốt thời gian dài như vậy.

Trong Mixdog 1.5.0, tôi đã xây dựng lại bộ máy bằng Rust. Đây là một bước chuyển đổi lớn được thực hiện với tầm nhìn cho tương lai lâu dài của Mixdog. Nhờ vậy, bộ máy dùng ít bộ nhớ hơn nhiều, xử lý nhiều phiên và agent cùng lúc tốt hơn, đồng thời chạy nhanh và ổn định hơn.

Trước tình trạng tài khoản Antigravity bị tạm ngưng ngày càng nhiều gần đây, tôi đã đưa vào Antigravity ACP để kết nối tới máy chủ ACP chính thức của Google. Cách này đi qua máy chủ chính thức và được biết là có nguy cơ bị tạm ngưng thấp hơn so với cách trước đây. Từ nay về sau, xin vui lòng sử dụng Antigravity bằng cách cài đặt và kết nối Antigravity ACP tại Cài đặt › Nhà cung cấp › Antigravity ACP.

Ngay sau khi chuyển đổi có thể vẫn còn sót một vài lỗi, nhưng từ giờ tôi sẽ quay lại phản hồi và khắc phục ngay lập tức như trước đây. Tôi sẽ cố gắng hết sức để mọi người thấy Mixdog cải thiện thật nhanh.

Trong lần khởi chạy đầu tiên sau khi cập nhật, dữ liệu hiện có của bạn sẽ được chuyển đổi sang định dạng mới và tiến trình sẽ được hiển thị. Nếu bạn có nhiều dữ liệu, quá trình này có thể mất một lúc, nên vui lòng đừng đóng ứng dụng cho đến khi hoàn tất.

Nếu gặp bất kỳ sự cố nào, vui lòng báo cho tôi biết trên [GitHub Issues](https://github.com/tribgames/mixdog/issues) hoặc trong ứng dụng tại Cài đặt › Giới thiệu › Gửi phản hồi. Lưu ý rằng một khi 1.5.0 đã chạy trên một thư mục dữ liệu, 1.4.5 sẽ không thể mở thư mục đó nữa. Nếu bạn có khả năng muốn quay lại 1.4.5, hãy sao chép thư mục dữ liệu của mình (`~/.mixdog/data`, hoặc `C:\Users\<username>\.mixdog\data` trên Windows) trước khi cập nhật. Để quay lại, hãy cài đặt lại 1.4.5 và thay thư mục dữ liệu bằng bản sao đó.

Một lần nữa, tôi xin gửi lời cảm ơn chân thành đến tất cả những ai đã luôn quan tâm và chờ đợi Mixdog.

### Tính năng mới

- **Antigravity ACP** — Bổ sung thẻ Antigravity ACP trong Cài đặt › Nhà cung cấp để cài đặt, đăng nhập và đăng xuất, cùng các mô hình và mức suy luận của dịch vụ này trong bộ chọn mô hình.
- **Bảng phiên** — Bổ sung các mục cho mục tiêu, việc cần làm, agent, ngữ cảnh, thay đổi và đầu ra, cùng thẻ Agent giúp nhóm agent theo vai trò và mô hình cũng như lọc theo trạng thái.
- **Thẻ tệp ở bảng bên** — Bổ sung các thẻ tệp vào bảng bên giúp giữ lại nội dung chỉnh sửa chưa lưu khi chuyển qua lại giữa các thẻ.
- **Proxy mạng** — Bổ sung các chế độ proxy hệ thống, `http`/`https`/`socks5` tùy chỉnh và tắt kèm kiểm tra kết nối trong Cài đặt › Hệ thống › Proxy mạng (#317).
- **Tạo phiên mới từ bất kỳ phiên nào** — Bổ sung khả năng bắt đầu một phiên mới độc lập từ bất kỳ phiên nào, không chỉ từ cuộc trò chuyện với bot (#336).
- **Danh sách mô hình Vertex AI** — Bổ sung các mô hình do nhà phát hành Vertex AI cung cấp vào danh sách, giúp các mô hình Gemini và Claude mới xuất hiện mà không cần cập nhật ứng dụng (#363).

### Thay đổi

- Thay đổi thao tác chuyển phiên để hiển thị cuộc trò chuyện ngay lập tức và chỉ tải phần đang hiển thị đối với các cuộc trò chuyện dài.
- Thay đổi kết nối từ xa trên điện thoại để bắt đầu kết nối trực tiếp tới máy tính ngay khi mở, đồng thời bổ sung đường truyền chuyển tiếp TCP và TLS cho các mạng chặn UDP.
- Thay đổi chuỗi mô hình dự phòng để chấp nhận hai mô hình từ cùng một nhà cung cấp và hiển thị cách đăng nhập của tuyến trên từng hàng (#367, #340).
- Thay đổi mục Gần đây trên thanh bên để hỗ trợ kéo thả: mục yêu thích thả vào đó sẽ được bỏ yêu thích, còn phiên thuộc dự án sẽ rời khỏi dự án của nó (#395).
- Thay đổi thao tác trình duyệt để thử phiên hiện có và thông tin đăng nhập đã lưu trước, chỉ chuyển giao mật khẩu, thẻ, mã hoặc bước xác minh danh tính.
- Thay đổi ứng dụng Android để hiển thị màn hình kết nối lại, tự động kết nối lại khi có mạng trở lại hoặc khi mở lại ứng dụng và cung cấp tùy chọn "Chọn máy tính khác".
- Thay đổi việc xóa worktree để chỉ xóa nhánh khi nhánh đó do Mixdog tạo và được git coi là đã gộp.

### Sửa lỗi

- Sửa lỗi ứng dụng bị chậm hoặc treo khi mở nhiều phiên (#316).
- Sửa lỗi điện thoại không kết nối trực tiếp được tới máy tính từ mạng bên ngoài và luôn phải đi qua máy chủ chuyển tiếp.
- Sửa lỗi nhấp chuột của Computer Use lệch mục tiêu trên màn hình HiDPI, và thao tác nhập của bạn làm tạm dừng mọi agent thay vì chỉ agent bị gián đoạn (#323).
- Sửa lỗi các worker và sub-agent đang làm việc bị hiển thị là đang treo (#319).
- Sửa lỗi ngày hết hạn của vé đặt lại bị cắt mất trong cửa sổ bật lên về mức sử dụng (#324).
- Sửa lỗi dòng trạng thái trực tiếp bị đè chữ lên nhau trong cửa sổ hẹp (#326).
- Sửa lỗi khung cửa sổ bị nhấp nháy khi chuyển tiêu điểm trên Windows.
- Sửa lỗi đầy ổ đĩa làm tắt dịch vụ chạy nền.
- Sửa lỗi lệnh `/stop` báo các tác vụ shell đã hoàn tất là "Không thể dừng".
- Sửa lỗi ứng dụng điện thoại mở bảng bên chậm, mất kết nối sau một lần lỡ xác nhận và bị kẹt khi bắt đầu nhập giọng nói.
- Sửa lỗi thẻ của phiên đã lưu trữ không tự đóng (#352).
- Sửa lỗi các nút trong hộp thoại giao diện skin bị đẩy ra khỏi vùng hiển thị (#384).
- Sửa lỗi nút lưu trữ nằm ở vị trí khác nhau trên mỗi hàng phiên (#357).
- Sửa lỗi thiết bị HID được chọn trong trình duyệt tích hợp không kết nối được và không hiển thị tên thiết bị (#313, #314).
- Sửa lỗi danh sách Phiên hiển thị các hàng trống hoặc nhảy lên đầu khi quay lại từ menu khác (#315).
- Sửa lỗi công thức toán hiển thị lỗi trong chốc lát khi đang phát trực tuyến.
- Sửa lỗi ứng dụng giữ nguyên màn hình trống khi không thể khởi động bộ máy; giờ đây thẻ báo lỗi khởi động sẽ xuất hiện.

## v1.4.5 - 2026-11-03

Bản phát hành này tăng tốc các cuộc trò chuyện Claude đang diễn ra, sắp xếp bảng Phiên theo dự án và nhánh, đồng thời ra mắt bảng Studio cùng các cải tiến về độ ổn định cho công việc song song.

### Tính năng mới

- **Bảng Studio** — Nhóm các sản phẩm tạo trong Studio thành bảng từ menu ô nhập và duyệt lại các tác phẩm trước bằng tính năng tìm kiếm trên thanh bên trái.
- **Dự án trong Phiên** — Gom nhóm các phiên theo dự án trong bảng Phiên, kèm danh mục con cho từng nhánh khi một dự án có nhiều nhánh.
- **Cài đặt màn hình bắt đầu** — Chọn nội dung mở ra khi tạo cửa sổ mới trong phần cài đặt, mặc định bắt đầu một phiên mới không gắn dự án mà không tích tụ các tab trống (#312).
- **Phản hồi Claude nhanh hơn** — Các cuộc trò chuyện Claude đang diễn ra giờ đây chỉ gửi tin nhắn mới sau lượt đầu tiên, giúp tăng tốc câu trả lời và tự động gửi lại toàn bộ khi cần.
- **Thiết bị HID trong trình duyệt tích hợp** — Các trang web trong trình duyệt tích hợp giờ đây có thể kết nối với phần cứng HID bạn chọn (#250).
- **Thao tác trang trong Visualize** — Agent giờ đây có thể nhấp chuột, nhập liệu và cuộn trang bên trong các trang HTML đang mở trong Visualize để tự mình kiểm tra giao diện.

### Thay đổi

- Thay đổi bảng Phiên để bắt đầu tác vụ từ nút + ở tiêu đề và hiển thị bot dưới dạng hàng cùng trạng thái tương ứng.
- Thay đổi Nhật ký yêu cầu để hiển thị thời lượng tính bằng giây, mô hình yêu cầu và mô hình phản hồi cho các yêu cầu thay thế (#306), cùng giá niêm yết API gói đăng ký.
- Thay đổi thông báo ở góc trên bên phải để cảnh báo về các lượt cài đặt, cập nhật ứng dụng, tạm dừng do giới hạn mức dùng, đăng nhập hết hạn và cuộc trò chuyện chưa lưu.
- Thay đổi danh sách việc cần làm để theo dõi các bước đang chờ, đang thực hiện, đã hoàn thành và đã bỏ qua, đồng thời không để bước bị chặn biến vòng tiến trình thành màu đỏ.
- Điều chỉnh các bảng bên và bộ sưu tập Studio để dùng chung khoảng cách nhất quán, kiểu trạng thái trống và hiệu ứng mờ dần ở cạnh trên và dưới.

### Sửa lỗi

- Sửa lỗi ứng dụng bị đơ, giật hoặc gặp sự cố do đột biến bộ nhớ trong các tác vụ nặng như tìm kiếm mã nguồn (#308).
- Sửa lỗi quá trình cài đặt bản cập nhật ứng dụng làm gián đoạn tác vụ đang chạy (#308).
- Sửa lỗi Claude bỏ qua tin nhắn gửi sau một lượt kết thúc mà không có phản hồi, vì nhầm đó là kết quả từ công cụ.
- Sửa lỗi quá trình kiểm tra worktree chạy nền mất tới hai phút trên Windows sau mỗi lần khởi chạy ứng dụng.
- Sửa lỗi cập nhật plugin hoàn tất trong im lặng mà không hiển thị thông báo hoàn thành nào (#307).
- Sửa lỗi popover ngữ cảnh bị che khuất trên màn hình điện thoại (#309) và dấu thời gian quá dài tràn khỏi cột trong Nhật ký yêu cầu (#310).
- Sửa lỗi nhấn phím `F2` trong ô nhập của phiên không đổi được tên của phiên đang mở.
- Sửa lỗi số lượng kết quả tìm kiếm hiển thị đường dẫn đầy đủ thay vì đường dẫn tương đối trong các thư mục có tên chứa số và dấu gạch nối (#304).

## v1.4.4 - 2026-11-02

Đã thêm tab Nhật ký yêu cầu trong Mức dùng, bảng bên trực tiếp cho agent phụ, lịch sử điều hướng phiên và các tùy chọn nâng cao cho nhà cung cấp tùy chỉnh.

### Tính năng mới

- **Nhật ký yêu cầu** — Thêm thẻ Nhật ký yêu cầu trong Mức dùng giúp lọc theo khoảng thời gian, trạng thái và mô hình, hiển thị token, chi phí, thời gian và trạng thái (#300).
- **Bảng bên cho agent phụ** — Thêm khả năng mở agent phụ từ cửa sổ Agent hoặc danh sách ô nhập; thu gọn bằng `Ctrl+B` và vẫn đọc được các phiên đã kết thúc.
- **Điều hướng phiên** — Thêm tính năng điều hướng tới và lui qua lịch sử phiên cùng vị trí trình soạn thảo bằng `Ctrl/Cmd+[` / `]`, `Alt+Left`/`Right` và các nút phụ chuột (#289).
- **Tùy chọn nhà cung cấp tùy chỉnh** — Thêm tham số yêu cầu JSON nâng cao, tiêu đề HTTP tùy chỉnh và chiến lược định tuyến OpenRouter (Auto, Price, Speed, Latency) trong Cài đặt → Mô hình (#231).
- **Phím tắt thu phóng giao diện** — Thêm tính năng thu phóng giao diện máy tính từ 85% đến 150% theo bước 5% bằng `Ctrl/Cmd+=`, `Ctrl/Cmd+-` và `Ctrl/Cmd+0` (#286).

### Thay đổi

- Điều chỉnh Computer Use để truyền delta phần tử, lưu vào bộ đệm OCR, đồng thời cuộn trang và gửi tổ hợp phím nền tới cửa sổ Mixdog mà không chiếm tiêu điểm.
- Thay đổi Mixy để tự trả lời những việc có thể giải quyết ngay, chỉ chuyển việc cho bot khác khi được chỉ định hoặc tiếp tục công việc, còn lại dùng agent phụ.
- Đồng bộ hóa các thẻ câu hỏi của phiên chuyển giao giữa các cuộc trò chuyện, xử lý cả hai thẻ cùng lúc khi trả lời, đóng hoặc hết thời gian.
- Thay đổi quản lý bộ nhớ để tự động lưu các tùy chọn rõ ràng, đồng thời yêu cầu xác nhận đối với các mục do agent đề xuất hoặc có phạm vi dự án chưa rõ.
- Thay đổi biểu tượng linh vật bot trên màn hình để chỉ xuất hiện khi bạn bật trong phần cài đặt.
- Thay đổi trang Bot để ẩn nhóm Agent theo mặc định; có thể bật lại từ menu ⋯ của trang và các lựa chọn trước đó vẫn được giữ nguyên.
- Điều chỉnh danh sách việc cần làm phía trên ô nhập để dễ đọc hơn: ghi chú của mỗi mục nay hiển thị ở một dòng riêng bên dưới mục đó.

### Sửa lỗi

- Sửa lỗi chuỗi chuyển giao tạo nhiều thẻ hoàn thành và dòng tiến độ bằng cách chỉ hiển thị một thẻ và một dòng tiến độ cho mỗi câu trả lời.
- Sửa lỗi các lần chạy ngầm (chu kỳ bộ nhớ, tìm kiếm web) hiển thị prompt làm tên phiên trong Nhật ký yêu cầu; giờ đây hiển thị thao tác kèm thẻ Nội bộ.
- Sửa lỗi Explore không chạy được khi chỉ cấu hình nhà cung cấp mô hình OAuth (#301).
- Sửa lỗi các tác vụ khởi chạy ngoài kho lưu trữ Git bị thất bại khi cài đặt worktree mặc định đang bật (#297).
- Sửa lỗi xóa plugin có thể xóa các tệp bên ngoài qua liên kết bên trong thư mục plugin, đồng thời khắc phục lỗi khóa tệp `EPERM` trên Windows khi cập nhật (#296).
- Sửa lỗi lịch trình và webhook của bot đã lưu trữ bị kích hoạt khi đang tắt hoặc không được kích hoạt lại khi khôi phục.
- Sửa lỗi các lệnh dòng lệnh ngầm không có phản hồi vẫn hiển thị trạng thái bình thường khi bị treo quá ngưỡng tiến độ.
- Sửa lỗi trình duyệt tích hợp bị văng khi một iframe bị xóa trong lúc lệnh đang thực thi.
- Sửa lỗi Computer Use từ chối các thao tác tiếp theo sau khi nhập văn bản hoặc không nhả nút chuột khi dừng khẩn cấp.
- Sửa lỗi phiên vừa bị xóa vĩnh viễn lại xuất hiện trở lại nếu ứng dụng được đóng ngay sau đó.

## v1.4.3 - 2026-10-31

Thêm phần cài đặt Worktree và dọn dẹp nhánh, thay thế tác vụ Goal bằng danh sách việc cần làm của phiên, và ra mắt các kiểu ô nhập tùy chỉnh.

### Tính năng mới

- **Cài đặt Worktree** — Thêm Cài đặt → Worktree hiển thị dung lượng đĩa, thao tác mở và xóa, cùng quy tắc tự động dọn dẹp sau 15 worktree hoặc 30 ngày không dùng.
- **Thao tác nhánh cho worktree** — Thêm thao tác Nhánh mới, Worktree mới và Dọn dẹp ở chân menu nhánh, kèm làm nổi bật kết quả tìm kiếm; Dọn dẹp sẽ bị vô hiệu hóa khi không có mục nào an toàn để xóa.
- **Danh sách việc cần làm của phiên** — Thêm danh sách việc cần làm thay thế tác vụ Goal, hiển thị tiến độ trực tiếp của agent và giữ lại việc cùng Goal khi đóng.
- **Kiểu ô nhập** — Thêm các kiểu ô nhập Đơn giản, Tiêu chuẩn và Chi tiết trong Cài đặt với xem trước trực tiếp, thanh công cụ thích ứng và xác nhận câu trả lời (#270, #276).
- **Cài đặt cách giao việc** — Thêm trang Cài đặt → Cách giao việc cho chỉ dẫn điều phối, cùng tính năng sửa trực tiếp chỉ dẫn Kiểu đầu ra với nút khôi phục mặc định (#291).
- **Chỉ định agent phụ thực thi quy trình** — Bổ sung lựa chọn agent phụ thực thi chạy mô hình riêng cho các tác vụ theo lịch và webhook.
- **Nhập dữ liệu từ Claude Desktop Cowork** — Thêm tính năng nhập cuộc trò chuyện từ Claude Desktop Cowork, ưu tiên hiển thị các cuộc trò chuyện có gắn dấu sao (#283).
- **Liên kết đường dẫn trong trò chuyện** — Hỗ trợ mở liên kết đường dẫn trên máy tính từ khung trò chuyện: thư mục mở như gốc trong bảng Tệp và tệp xem được mở trong Visualize (#277).
- **Thao tác chạm cho ảnh trên điện thoại** — Thêm thao tác chụm ngón tay, vuốt và chạm hai lần để thu phóng ảnh trong trò chuyện và Visualize trên điện thoại (#275).
- **Mức sử dụng chế độ nhanh** — Thêm dòng thống kê riêng cho các lượt gọi ở chế độ nhanh của mô hình, với bảng sử dụng căn chỉnh phù hợp màn hình điện thoại (#288).
- **Tự động hóa vòng đời phiên** — Tự động lưu trữ các phiên không hoạt động sau 7 ngày và xóa sau 90 ngày trong thời gian rảnh.
- **Tạm dừng thông báo khi đang dùng máy tính** — Tạm dừng gửi thông báo đẩy đến điện thoại khi bạn đang chủ động dùng máy tính này.

### Thay đổi

- Các dòng hoạt động công cụ nay gom các thao tác lặp lại thành nhãn có đếm số lần và tên tác vụ, như "Quản lý worktree ×4".
- Các thay đổi cài đặt và chỉ dẫn ở bất kỳ đâu nay áp dụng ngay từ lượt tiếp theo mà không cần khởi động lại phiên hay làm hỏng bộ nhớ đệm prompt.
- Tìm kiếm web tải ngay lập tức mà không cần bước gọi công cụ trì hoãn, giúp tra cứu nhanh hơn.
- Thao tác vuốt để đóng trình duyệt từ xa trên điện thoại nay chỉ nhận diện ở dải mép trái nhằm tránh vô tình đóng khi tương tác trang web.
- Số liệu sử dụng token của agent trên ô nhập cập nhật trong khoảng một giây sau mỗi lượt gọi mô hình.
- Tiến trình dọn rác khi rảnh nay thu hồi cả bộ nhớ đệm ngoài, giúp giảm dung lượng bộ nhớ của daemon.
- Giới hạn thời gian của Goal nay chỉ đóng vai trò là mức chặn trên; agent sẽ kết thúc ngay khi công việc được xác minh thay vì chạy hết toàn bộ thời gian, và loại bỏ `--time-mode`.

### Sửa lỗi

- Khắc phục tình trạng mất lượt chưa lưu sau sự cố hoặc khởi động lại nhờ cơ chế chuyển giao lượt bền bỉ và khôi phục điểm kiểm tra.
- Sửa lỗi tiến trình kết xuất của bản máy tính bị văng khi thả chuột sau khi quét chọn văn bản.
- Sửa lỗi chuyển phiên phải dựng lại nhật ký hoặc phát lại hiệu ứng chuyển động bằng cách giữ các cuộc trò chuyện gần đây luôn sẵn sàng.
- Sửa lỗi Goal bị đình trệ tính cả thời gian chờ vào giới hạn thời gian, lặp lại thông báo hoặc thay thế Goal hiện có mà không có xác nhận.
- Sửa lỗi đăng nhập trình kết nối hết hạn sau một giờ bằng cách yêu cầu mã làm mới, và tránh nhầm tài khoản khi tái sử dụng tên cũ (#285).
- Sửa lỗi cập nhật plugin trên Windows thất bại do lỗi khóa tệp `EPERM` khi đổi tên thư mục (#284).
- Sửa lỗi cài đặt thất bại do các tập lệnh của onnxruntime-node bị xóa khi thu gọn embedding (#282).
- Sửa lỗi khởi động dịch vụ bộ nhớ bị treo do các khóa PostgreSQL mồ côi sau khi tiến trình dừng đột ngột (#278).
- Sửa lỗi reCAPTCHA và tiện ích xác thực trong trình duyệt nội bộ bằng cách cấp quyền truy cập bộ lưu trữ tương thích với Chrome.
- Sửa lỗi báo cáo của agent phụ không đến được agent Lead khi bị gián đoạn bởi nhắc nhở, dữ liệu đầu vào đang chờ hoặc lỗi phát sinh sau đó.
- Sửa lỗi Computer Use khởi động lại máy chủ nhập liệu khi đọc màn hình chậm và báo lỗi trình quan sát trong các khoảng dừng nhập liệu ngắn.
- Sửa lỗi tìm kiếm bộ nhớ bỏ sót từ nội dung tiếng Hàn trong các truy vấn đa ngữ, đồng thời tối ưu hóa quét từ khóa chính xác.
- Sửa lỗi liên kết web và tab trình duyệt truyền trực tiếp trên điện thoại không vừa màn hình hoặc không mở trong Visualize.
- Sửa lỗi các hàng chọn màu bị đè lên phần mô tả trong cửa sổ Cài đặt thu hẹp và tránh ghi đè các chỉnh sửa chỉ dẫn diễn ra đồng thời (#287).
- Sửa lỗi việc chạy `npm ci` bên trong một worktree làm trống `node_modules` của checkout chính; nay mỗi worktree sẽ tự cài đặt các phụ thuộc riêng.
- Sửa lỗi gửi lại tác vụ bị lỗi khởi động (như trong thư mục không hỗ trợ worktree) liên tục lặp lại thông báo "could not be resumed" cho đến khi khởi động lại (#279).
- Sửa lỗi các công cụ Git và tài liệu Office gặp lỗi trên Windows khi đường dẫn thư mục tạm thời của phiên trở nên quá dài.
- Sửa lỗi các mô hình Vertex AI Gemini 4 Argon và Gemini 3.8 Flash thiếu tùy chọn mức suy luận; giờ đây lựa chọn (Thấp, Trung bình, Cao) đã xuất hiện và được gửi kèm theo yêu cầu (#292).

## v1.4.2 - 2026-10-29

Cải thiện bộ điều phối agent với Explore, một agent chuyên khảo sát mã nguồn, cùng kỹ năng Test Suite giúp kiểm chứng chặt chẽ hơn; đồng thời bổ sung Vertex AI và hỗ trợ nhiều tài khoản trên mỗi trình kết nối.

### Tính năng mới

- **Explore** — Thêm agent khảo sát chỉ đọc (tùy chọn) để Lead có thể giao cùng lúc nhiều câu hỏi về mã nguồn; chọn mô hình tại Quy trình → Agent tích hợp.
- **Kỹ năng Test Suite** — Thêm kỹ năng tích hợp để viết, chạy, chẩn đoán lỗi và dọn dẹp bộ kiểm thử của dự án.
- **Vertex AI** — Thêm Vertex AI với các mô hình Gemini, Claude và mô hình mở, đăng nhập bằng khóa tài khoản dịch vụ, tài khoản gcloud hoặc khóa API chế độ express (#249).
- **Nhiều tài khoản trong một trình kết nối** — Cho phép gắn nhiều tài khoản vào cùng một trình kết nối; agent sẽ dùng tài khoản gần nhất trừ khi bạn chỉ định tài khoản khác.
- **Khóa và header cho nhà cung cấp tùy chỉnh** — Cho phép thêm nhiều khóa API dự phòng để tự động chuyển đổi khi hết hạn mức, cùng các HTTP header riêng cho mỗi yêu cầu (#233, #239).
- **Quyền dùng công cụ kết nối cho bot** — Thêm tùy chọn Tự động, Cần phê duyệt và Đã tắt cho từng công cụ của mỗi trình kết nối trong hồ sơ bot (#264).
- **Phê duyệt ngay trên bot nổi trên màn hình** — Hiển thị nội dung yêu cầu cùng hai nút Cho phép và Từ chối ngay trong bong bóng thoại của bot trên màn hình.
- **Dừng mọi lệnh chạy nền** — Thêm `/stop` để dừng toàn bộ lệnh chạy nền của phiên, đồng thời hỗ trợ `/shells` và `/mcp login` trên bản máy tính.

### Thay đổi

- Khi bước kiểm tra thất bại, agent sẽ sửa tận gốc nguyên nhân thay vì chạy lại, tăng thời gian chờ hoặc bỏ qua.
- Tắt mặc định tính năng bot tự kiểm tra định kỳ và giữ nóng bộ nhớ đệm prompt.
- Bản máy tính và CLI nay tuân theo proxy hệ thống, áp dụng kịch bản PAC và danh sách ngoại lệ cho từng địa chỉ trên máy tính, đồng thời kết nối trực tiếp với các địa chỉ nội bộ (local) và mạng LAN.
- Dòng hoạt động của công cụ chỉ hiển thị thời gian đã trôi qua khi lệnh vẫn đang chạy.
- Khi agent bị dừng vì được cho là không còn tiến triển, hệ thống sẽ ghi lại một dòng `stall_abort` vào `history/tool-failures.jsonl` để có thể báo cáo nếu agent bị dừng nhầm.
- Trên Windows, Git nay khởi chạy trực tiếp `git.exe` và dùng ít tiến trình hơn khi ghi nhận thay đổi của lượt, giúp xử lý lượt, Hoàn tác/Áp dụng lại và gọi công cụ git nhanh hơn.

### Sửa lỗi

- Sửa lỗi dừng lệnh trên Windows: các tiến trình con vẫn tiếp tục chạy sau khi nhấn Dừng, Vẫn giải phóng, hết thời gian chờ hoặc đóng phiên, lệnh chạy nền có thể bị treo khi dừng, và một tiến trình cũ không liên quan có thể bị nhận nhầm là tiến trình còn sót lại (#259). Mỗi lệnh nay chạy trong một Windows job riêng; đặt `MIXDOG_SHELL_ALLOW_BREAKAWAY=1` để cho phép lệnh khởi chạy tiến trình bên ngoài job đó.
- Sửa lỗi phòng trò chuyện nhóm lặp lại thông báo "không thể trả lời" cho từng bot khi hết hạn mức sử dụng; nay chỉ dừng một lần và nêu rõ lý do.
- Sửa các lỗi hiển thị phiên: các phiên dài hoặc đã rút gọn không thể cuộn ngược về tin nhắn đầu tiên, thông báo "Phiên không khả dụng" xuất hiện khi các phiên khác gửi bản cập nhật lớn, và ngăn kéo Phiên trên điện thoại mở trang Bot thay vì cuộc trò chuyện.
- Sửa lỗi không nhập được các cuộc trò chuyện Codex chỉ còn lưu dưới dạng tệp nén (#262).
- Sửa lỗi đăng nhập trình kết nối lặp lại thông báo "Unrecognized client_id" sau khi dịch vụ quên thông tin đăng ký của Mixdog (#269).
- Sửa lỗi giao diện TUI làm mất phần cuối của các URL đăng nhập dài, đồng thời thêm phím tắt `Ctrl+Y` để sao chép (#261).
- Sửa lỗi không thể bắt đầu nhập giọng nói và lỗi lưu cài đặt hoặc phiên trên các máy Windows đang tải nặng.
- Sửa lỗi các ô bảng chứa chữ Trung hoặc chữ Nhật làm bảng bị tràn khỏi khung.
- Sửa lỗi các mô hình Vertex AI thiếu tùy chọn gói dịch vụ (Standard, Flex, Priority) và các yêu cầu Flex đang xếp hàng bị ngắt sau một phút (#271).
- Sửa lỗi chỉ một lần đọc tiến độ thất bại đã làm bộ đếm hoạt động ngừng cập nhật, khiến agent bị dừng nhầm vì tưởng là không còn tiến triển.
- Sửa lỗi `verify` của Computer Use bỏ cuộc sau 2 giây bất kể `timeout_ms`, và chờ đợi không cần thiết khi không đọc được văn bản của cửa sổ chạy dưới quyền quản trị (#274).

## v1.4.1 - 2026-10-27

Đã sửa lỗi đăng nhập qua SSH, lỗi thiết lập truy cập PC và các agent bị dừng trên các mô hình Anthropic, đồng thời thêm nút chuyển đổi chế độ xem cho các thẻ Visualize song song.

### Tính năng mới

- **Đăng nhập không cần trình duyệt** — Đã thêm tính năng đăng nhập bằng mã thiết bị cho ChatGPT và Grok, hiển thị URL hoặc mã đăng nhập trong bảng điều khiển TUI qua SSH hoặc khi không có màn hình (#242).
- **Chuyển đổi chế độ xem Visualize** — Đã thêm nút chuyển đổi chế độ xem vào viên thu phóng của thẻ Visualize song song, để hiển thị cả hai ngăn hoặc từng ngăn một.
- **Cài đặt APK từ cuộc trò chuyện** — Đã thêm tính năng mở tệp APK đã tải xuống trong trình cài đặt gói Android thay vì trang chia sẻ (#241).

### Thay đổi

- Đã thay đổi các bot để liên hệ với một bot khác bằng bot id của bot đó khi gửi đến, đọc hoặc kiểm tra bot đó.
- Đã thay đổi thanh bên, dấu chấm chưa đọc và quá trình khởi tạo agent để phản hồi nhanh hơn với danh sách phiên dài.

### Sửa lỗi

- Đã sửa lỗi thiết lập truy cập PC bị thất bại trên các PC có thư mục gốc của ổ đĩa mang quyền chỉ kế thừa, và hiển thị lý do tại sao quá trình phê duyệt chưa hoàn tất (#251).
- Đã sửa lỗi các agent trên các mô hình Anthropic bị dừng do bị coi là không phản hồi trong khi đang suy nghĩ hoặc ghi một tệp lớn (#248).
- Đã sửa lỗi các agent trên các tuyến Responses tùy chỉnh bị coi là không phản hồi trước khi có đầu ra đầu tiên (#244).
- Đã sửa lỗi Computer Use, Browser Use và lệnh gọi lại đăng nhập bị thất bại với lỗi "bad port" trên một số PC.
- Đã sửa lỗi việc chọn mô hình chính trên nhà cung cấp của mô hình dự phòng bị thất bại với lỗi "duplicate route provider".
- Đã sửa lỗi việc tự động chuyển sang mô hình dự phòng gửi tất cả các công cụ MCP cùng một lúc.
- Đã sửa lỗi các cuộc trò chuyện Claude và Codex được nhập bị mất lịch sử ban đầu, tiêu đề hoặc trang, và hiển thị việc sử dụng công cụ của chúng dưới dạng các hàng hoạt động thu gọn (#245).
- Đã sửa lỗi các worktree mồ côi còn sót lại và nhánh mặc định bị đưa vào một worktree được quản lý (#247).
- Đã sửa lỗi bot vẫn hiển thị là đang làm việc sau khi công việc được giao đã kết thúc, và phiên được nén bị thiếu dấu chấm hoàn thành.
- Đã sửa lỗi bộ nhớ đệm prompt bị tạo lại sau một yêu cầu bị gián đoạn hoặc sau khi khởi động lại.
- Đã sửa lỗi bảng hoặc khối mã ở cuối câu trả lời bị mất viền dưới, và các bảng hẹp trên điện thoại bị mất khoảng cách giữa các ô.

## v1.4.0 - 2026-10-27

Cải thiện khả năng làm việc từ xa từ điện thoại cùng với Browser Use và Computer Use, đồng thời tinh gọn agent harness để bỏ qua các bước kiểm tra thừa và hoàn thành công việc nhanh hơn.

### Tính năng mới

- **Màn hình PC từ xa** — Đã thêm tính năng xem và điều khiển màn hình PC từ điện thoại của bạn qua kết nối WebRTC trực tiếp với các phím đặc biệt và viên trạng thái trên PC.
- **Truy cập PC** — Đã thêm quyền truy cập tùy chọn vào yêu cầu quyền quản trị, màn hình khóa và `Ctrl`+`Alt`+`Del` từ điện thoại của bạn, được phê duyệt một lần trong phần thiết lập Computer Use hoặc bằng mật khẩu Windows của bạn.
- **Xem trực tiếp trình duyệt** — Đã thêm tính năng truyền phát trình duyệt trong ứng dụng tới điện thoại của bạn qua WebRTC, điều chỉnh các trang tiếp quản cho vừa màn hình kèm khả năng gõ trực tiếp từ bàn phím di động.
- **Kiểm soát thông báo** — Đã thêm cài đặt thông báo theo từng thiết bị, tắt tiếng cuộc trò chuyện, giờ yên tĩnh và thông báo lỗi trong Cài đặt → Thông báo, kèm theo Cho phép trên thông báo phê duyệt (#221, cảm ơn @dislight1123).
- **Công việc do bot giao** — Đã thêm một dòng trực tiếp cho mỗi công việc bên dưới câu trả lời đối với các tác vụ mà bot giao, hiển thị tiến độ và cho phép bạn trả lời câu hỏi trong cuộc trò chuyện.
- **Thông tin đăng nhập đã lưu** — Đã thêm tính năng tự động đăng nhập bằng thông tin lưu sẵn và mã dùng một lần, được quản lý trong Cài đặt → Xác thực mà mô hình không bao giờ nhìn thấy thông tin bảo mật.
- **Nhập thông tin đăng nhập Chrome** — Đã thêm tính năng nhập thông tin đăng nhập đã lưu trên Chrome, bao gồm cả các thông tin đăng nhập mã hóa liên kết ứng dụng mới hơn, vào trang Đăng nhập được thiết kế lại với công tắc lưu/duy trì đăng nhập.
- **Đăng nhập từ email của bạn** — Đã thêm tính năng mở liên kết đăng nhập và điền mã từ email đã xác minh của bạn, đồng thời ghi nhớ nhà cung cấp danh tính mà mỗi trang web đã sử dụng.
- **Thông tin đăng nhập đã lưu trong Chrome và Edge** — Đã thêm khả năng Computer Use tự điền thông tin đăng nhập đã lưu vào chính Chrome hoặc Edge của bạn mà không để lộ cho mô hình.
- **Giữ nóng bộ nhớ đệm prompt** — Đã thêm tính năng tự động giữ nóng bộ nhớ đệm prompt cho các mô hình Anthropic trong Cài đặt → Ngữ cảnh, học thói quen quay lại của bạn và giữ nóng bot trước các lần chạy theo lịch.
- **Thêm kết nối Google** — Đã thêm tính năng kết nối nhiều tài khoản Google vào Gmail, Calendar và Drive, chọn tài khoản cho từng yêu cầu với lời nhắc đăng nhập rõ ràng.

### Thay đổi

- Đã thay đổi các agent để xác minh một lần sau tất cả chỉnh sửa thay vì giữa tác vụ, chạy các lệnh gọi công cụ độc lập cùng nhau và giữ cho các cập nhật tiến độ ngắn gọn.
- Đã chia Cài đặt thành bốn phần: Cơ bản, Hành vi AI, Tích hợp và Hỗ trợ.
- Đã thay đổi menu Phiên để cho phép bạn chọn phần thanh bên nào sẽ hiển thị.
- Đã thay đổi thao tác gõ phím, chuyển đổi phiên và thẻ, Tìm kiếm, Cài đặt, các bảng bên, terminal và Thay đổi để mở ngay lập tức, với hiệu ứng hoạt họa trạng thái mượt mà hơn.
- Đã thay đổi các yêu cầu phê duyệt từ phiên giao việc của bot để hiển thị trong mọi cuộc trò chuyện đang chờ, với cùng từ ngữ và phím trên mỗi thẻ phê duyệt.
- Đã thay đổi các hàng phiên và bot để hiển thị biểu tượng tam giác màu hổ phách khi chờ phê duyệt, biểu tượng dấu hỏi cho câu hỏi và số lượng công việc đang chờ.
- Đã thay đổi các phiên tác vụ của bot và agent phụ để có dấu chấm chưa đọc riêng, được đánh dấu đã đọc cùng với cuộc trò chuyện mà chúng báo cáo.
- Đã thay đổi để điện thoại được ghép nối đọc, xem trước, tải xuống và mở tệp tương tự như trên PC.
- Đã thay đổi bộ chọn tệp `@` để xếp hạng các đường dẫn nông trước, mở với các tệp làm việc gần đây và tìm tệp trong các thư mục liên kết (#228, cảm ơn @reeves-ai-lch).
- Đã thay đổi Visualize để mở các trang từ bất kỳ thư mục cục bộ nào, đặt tên trang chỉ mục theo thư mục của chúng.
- Đã thay đổi cửa sổ bật lên mức sử dụng và thanh ghim mức sử dụng để hiển thị từng giới hạn thành một dòng phía trên thanh có chiều rộng đầy đủ.
- Đã thay đổi công cụ shell để chấp nhận thư mục làm việc tùy chọn và từ chối các lệnh sleep từ 2 giây trở lên.
- Đã thay đổi các lần chạy terminal của agent và trang trình duyệt để hiển thị thẻ của chúng trên PC và thiết bị được ghép nối, được mở trực tiếp từ các dòng bản ghi.
- Đã thay đổi Browser Use để giới hạn số trang chạy nền trên mỗi phiên và đóng chúng lại sau khi một lượt kết thúc.
- Đã thay đổi thời gian chờ thử lại để hiển thị lý do cố định và đếm ngược trực tiếp thay vì đoạn văn bản lỗi thô.
- Đã thay đổi cuộc trò chuyện với bot để không hiển thị thẻ tệp bị thay đổi bên dưới câu trả lời, tách các tin nhắn cách xa nhau và chia sẻ một dòng cho thời gian và chuyển giao.
- Đã thay đổi danh sách ngôn ngữ để hiển thị tiếng Hàn bằng chính tên bản ngữ của nó.
- Đã thay đổi tính năng kiểm tra định kỳ của Mixy để chạy mỗi giờ theo mặc định, với khoảng thời gian có thể tùy chọn trong Cài đặt → Bot.
- Đã thay đổi ứng dụng điện thoại để kết nối trực tiếp với PC của bạn khi mạng cho phép, tự động chuyển về relay.
- Đã thay đổi các bảng bên để dùng chung một chiều rộng, có thể điều chỉnh từ 280 đến 1160 pixel.
- Đã điều chỉnh dock bên của điện thoại để đóng bằng cách vuốt vào bất kỳ vị trí nào trên trang, đồng thời tạo hiệu ứng động mượt mà hơn cho các hàng trong ngăn kéo và ánh lấp lánh văn bản.

### Sửa lỗi

- Đã sửa lỗi bố cục ngăn chia bị mất khi bộ nhớ cục bộ của ứng dụng bị đặt lại.
- Đã sửa lỗi cạnh bảng, đường phân cách và màu sắc bị dịch chuyển khi mở hoặc đóng bảng bên.
- Đã sửa lỗi nội dung trong ngăn kéo của điện thoại bị biến mất trong khi đang trượt đóng.
- Đã sửa lỗi bot được ghim bị lệch khỏi cạnh phải của khung nhập văn bản sau khi đóng bảng bên, và các cuộc trò chuyện bị tụt xuống một dòng khi truy cập.
- Đã sửa lỗi hàng của bot không quay hoặc không hiển thị dấu chấm chưa đọc trong khi các phiên tác vụ của nó đang hoạt động.
- Đã sửa lỗi nhấp vào thông báo trên máy tính khiến thanh bên vẫn ở phiên trước đó hoặc không phản hồi khi cửa sổ bị ẩn.
- Đã sửa lỗi trả lời thẻ câu hỏi ở cuối cuộc trò chuyện khiến bản ghi ngừng cuộn theo câu trả lời.
- Đã sửa lỗi các phiên tác vụ được tạo với mô hình rõ ràng bị thất bại với lỗi "service is not defined".
- Đã sửa lỗi tính năng kiểm tra định kỳ của Mixy vẫn chạy trong khi bạn vẫn đang sử dụng ứng dụng máy tính.
- Đã sửa lỗi Computer Use gõ phím vào các cửa sổ tự đưa lên trên cùng và ghi vào các trường chỉ đọc hoặc bị vô hiệu hóa.
- Đã sửa lỗi mật khẩu đã lưu dài hơn 4.096 ký tự bị cắt ngắn và các thông tin bí mật ngắn hơn bốn ký tự không được che trong cuộc trò chuyện.
- Đã sửa lỗi lượt thử lại trong hàng đợi của một lượt thất bại và lựa chọn kỹ năng của quy trình bị mất sau khi khởi động lại (#229, cảm ơn @22nsuk).
- Đã sửa lỗi tính năng tự động tiếp tục hạn mức qua SSH đọc hạn mức của máy chủ thay vì của PC khi PC đang giữ phiên đăng nhập (#232, cảm ơn @22nsuk).
- Đã sửa lỗi phím tắt `Option`+`Left`/`Right` không di chuyển theo từng từ trong các trường văn bản trên macOS (#230, cảm ơn @wudys).
- Đã sửa lỗi lựa chọn ngữ cảnh của hồ sơ agent không được giữ lại (#226, cảm ơn @22nsuk) và Cursor bị lỗi khi xảy ra xung đột ngữ cảnh được lưu trữ (#225, cảm ơn @22nsuk).
- Đã sửa lỗi phiên tác vụ đang chờ hiển thị là bị đình trệ và tài khoản kết nối bị vô hiệu hóa không thể bật lại được.
- Đã sửa lỗi mất lần thử lại khi gặp lỗi hết hạn đăng nhập trong lượt làm việc, và bảng trình duyệt hiển thị trang trống sau khi đóng trang cuối cùng.
- Đã sửa lỗi nhấp vào tệp đính kèm trong cuộc trò chuyện dài hoặc đã nén bị báo lỗi "This conversation has no such attachment."
- Đã sửa lỗi bảng agent trên điện thoại hiển thị tiêu đề Hồ sơ bị trùng lặp phía trên các thẻ của chính nó.
- Đã sửa lỗi khung hiển thị Thay đổi của bảng bên có tiêu đề là Hồ sơ sau khi hồ sơ của một bot vừa được mở ở đó trước đó.
- Đã sửa lỗi danh sách phiên và cuộc trò chuyện trên điện thoại Android bị đơ sau thao tác vuốt nhanh rồi nhảy vị trí.
- Đã sửa lỗi tiêu đề mục trên thanh bên vẫn được làm nổi bật sau khi nhấp, và biểu tượng xoay của chúng bị ẩn trong khi nút menu hiển thị.
- Đã sửa lỗi việc nén cuộc trò chuyện làm mất các kỹ năng và quy tắc hiện tại thay vì xây dựng lại chúng từ các nguồn đang hoạt động.
- Đã sửa lỗi Mixy tự xuất hiện sau khi kiểm tra khởi động thất bại, đọc các lượt kiểm tra rồi biến mất (#243, cảm ơn @Jichiro-S).
- Đã sửa lỗi các phiên hiện có bỏ qua cài đặt nén hiện tại và các nhánh rẽ bị nén quá sớm (#237, cảm ơn @22nsuk; #238, cảm ơn @skywhale345).
- Đã sửa lỗi bot yêu cầu bạn trong cuộc trò chuyện giải CAPTCHA hoặc thực hiện bước đăng nhập thay vì bàn giao trang cho bạn.

## v1.3.5 - 2026-10-24

Đã thêm biểu cảm emoji, kiểm tra định kỳ và đăng nhập mô hình máy chủ SSH, cùng với các kết nối Google đã xác minh, vuốt ngăn kéo trên điện thoại và nhiều bản sửa lỗi toàn diện.

### Tính năng mới

- **Biểu cảm emoji** — Đã thêm biểu cảm emoji của bot trên tin nhắn người dùng với nút bật/tắt trong Cài đặt → Chung → "Biểu cảm".
- **Kiểm tra định kỳ** — Đã thêm tính năng đánh giá nền 30 phút một lần trong Cài đặt → Hồ sơ, nơi bot chính kiểm tra các phiên đang hoạt động và chỉ thức dậy khi có điều cần chú ý.
- **Đăng nhập máy chủ SSH** — Đã thêm khả năng chạy mô hình bằng chính thông tin đăng nhập nhà cung cấp của máy chủ SSH và thiết lập tệp khóa riêng tư khi kết nối (#204).
- **Kết nối Google** — Đã thêm các kết nối Google Calendar và Drive tích hợp sẵn với đăng nhập đã xác minh, yêu cầu tất cả các quyền và duy trì Gmail bằng mật khẩu ứng dụng.
- **Điều hướng vuốt trên điện thoại** — Đã thêm thao tác vuốt ngang ở bất kỳ vị trí nào trên điện thoại để mở danh sách phiên hoặc dock tệp.

### Thay đổi

- Đã thay đổi tính năng xem trước tệp Office để hiển thị qua Microsoft Office khi thiếu LibreOffice, phát hiện cài đặt ngay lập tức và yêu cầu mật khẩu của các tệp được bảo vệ.
- Đã thay đổi để có thể đổi tên lịch trình, bot, phòng và phiên Lead từ menu của chúng, đồng thời giữ nguyên thời gian chạy một lần.
- Đã thay đổi kho lưu trữ bí mật trên Linux để dùng tệp cục bộ được bảo vệ khi không có chùm chìa khóa, đồng thời giải thích lý do không thể đọc khóa (#204).
- Đã thay đổi cuộc trò chuyện với bot để hiển thị nội dung trao đổi với các phiên khác ngay trong dòng, và nhấp vào bong bóng thoại của bot chính để đóng lại.
- Đã thay đổi ứng dụng để mở nhanh hơn bằng cách hiển thị cuộc trò chuyện và danh sách phiên trước khi tải agent, và việc chuyển lại phiên gần đây giờ đây sẽ hiển thị ngay lập tức.

### Sửa lỗi

- Đã sửa lỗi bot trong phòng đã tắt vẫn tiếp tục đến lượt xử lý, đồng thời gọi tên rõ ràng khi được nhắc tới (#215).
- Đã sửa lỗi thẻ phê duyệt chiếm tiêu điểm khi đang nhập trong ô nhập, và hiển thị biểu tượng chờ phê duyệt trên trình duyệt trong danh sách phiên điện thoại.
- Đã sửa lỗi đầu ra công cụ dài trên điện thoại không tải được qua Hiển thị đầu ra đầy đủ, và cuộc trò chuyện đã mở bị kẹt ở khung xương tải.
- Đã sửa lỗi chuyển đổi giữa các phiên gửi bản nháp ô nhập đang soạn dở đến nhầm cuộc trò chuyện (#217).
- Đã sửa lỗi menu chuột phải và menu hàng đóng bất ngờ mỗi khi agent nền cập nhật hoặc bản ghi cuộc trò chuyện cuộn.
- Đã sửa lỗi tự động đăng nhập trình duyệt thất bại khi gặp thử thách CAPTCHA hoặc tiến trình worker bị sự cố, giữ nguyên định danh trình duyệt qua các lượt kiểm tra Cloudflare.
- Đã sửa lỗi các cặp thay thế emoji bị hỏng khiến yêu cầu mô hình thất bại, và cô lập khoảng thời gian hết hạn mức để chỉ chặn các mô hình bị ảnh hưởng (#209).
- Đã sửa lỗi agent đã hoàn thành bị đánh dấu là đã hủy khi đóng, và cho phép chỉnh sửa trực tiếp định nghĩa tại chỗ (#211, #216).

## v1.3.4 - 2026-10-23

Đã sửa lỗi cuộn trên điện thoại bị dừng hoặc giật nhảy, danh sách mô hình thiếu các mô hình từ nhà cung cấp và bảng bị rung lắc khi đang phát trực tuyến phản hồi.

### Sửa lỗi

- Đã sửa lỗi vuốt nhanh trên Android bị dừng giữa chừng trong danh sách phiên, cũng như ngay sau khi quay lại ứng dụng.
- Đã sửa lỗi cuộn lên trong cuộc trò chuyện trên Android bị giật hoặc nhảy giữa chừng.
- Đã sửa lỗi các bảng bị rung lắc sang hai bên khi câu trả lời đang phát trực tuyến trong đoạn chat lập trình.
- Đã sửa lỗi lệnh Stop của phòng bỏ sót phản hồi, phê duyệt hoặc tin nhắn của thành viên kết thúc ngay sau đó (#201).
- Đã sửa lỗi các tùy chọn đã chọn trên thẻ câu hỏi bị mất khi trả lời từ ô soạn thảo (#202).
- Đã sửa lỗi agent phụ không khởi động được khi mô hình của nó được cung cấp bằng tên hiển thị (#203).
- Đã sửa lỗi các agent yêu cầu bạn đóng các agent phụ đã hoàn thành thay vì tự đóng chúng.
- Đã sửa lỗi danh sách mô hình trong trình chỉnh sửa agent, hồ sơ bot và ô soạn thảo thiếu các mô hình từ OpenCode Go, OpenRouter và các nhà cung cấp khác (#205).

## v1.3.3 - 2026-10-22

Đã thêm cài đặt định dạng giờ 12/24 giờ, tệp đính kèm Office định dạng cũ và tính năng thu gọn nội dung dán dài, đồng thời cuộn mượt hơn trên điện thoại, nén ổn định hơn cùng các bản sửa lỗi toàn diện cho phòng và bot.

### Tính năng mới

- **Định dạng giờ** — Đã thêm Cài đặt → Chung → "Định dạng giờ" (điện thoại: Cài đặt → Hiển thị) để hiển thị thời gian theo Hệ thống, 12 giờ hoặc 24 giờ.
- **Tệp đính kèm Office định dạng cũ** — Đã thêm tính năng gửi tệp `.xls`, `.doc` và `.ppt`; chúng sẽ được chuyển đổi qua LibreOffice khi tính năng Office được cài đặt (#163).
- **Nội dung dán dài** — Đã thêm tính năng thu gọn các nội dung dán hơn 1.000 ký tự trong ô soạn thảo, và thu gọn tin nhắn đã gửi dài hơn 20 dòng phía sau "Xem thêm" (#186).
- **Mọi người trong phòng** — Đã thêm `@all` để gọi tất cả thành viên trong phòng, và chỉ định tên thành viên phòng từ phiên khác để kết nối (#164, #180).
- **Tác vụ mới không theo dự án** — Đã thêm `Ctrl+Alt+N` để mở tác vụ mới không gắn với dự án nào (#185).
- **Tất cả tài khoản sử dụng** — Đã thêm tính năng mở rộng mọi tài khoản đã đăng nhập trong bảng mức dùng và thanh tác vụ bên.
- **Đầu vào hình ảnh theo từng mô hình** — Đã thêm lựa chọn Tự động/Bật/Tắt cho "Đầu vào hình ảnh" đối với từng mô hình nhà cung cấp tùy chỉnh (#191).
- **Thanh mục tiêu** — Đã thêm vòng tiến độ, thanh thu gọn chỉ hiển thị số lượng và xác nhận dừng nội tuyến vào Thanh mục tiêu.

### Thay đổi

- Đã thay đổi danh sách phiên để ẩn các phiên agent phụ và phiên đã lưu trữ; các phiên agent phụ không hoạt động sẽ được lưu trữ sau 3 ngày và xóa sau 30 ngày (#165).
- Đã thay đổi việc đổi mô hình của bot để áp dụng cho các cuộc trò chuyện đang mở từ lượt tiếp theo (#166).
- Đã thay đổi phê duyệt bot để chỉ hỏi trong cuộc trò chuyện riêng của bot, các thành viên phòng sẽ tuân theo quy tắc của cuộc trò chuyện gốc (#167).
- Đã thay đổi diện mạo của Mixy thành hai tai cụp và chiếc đuôi dày có chóp sáng màu hơn.
- Đã thay đổi vị trí của bot chính thành một menu thả xuống duy nhất trong Cài đặt, thêm vị trí tự do và hiển thị ảnh tải lên của bot (#178, #179).
- Đã thay đổi các phiên agent ở thanh bên để chỉ hiển thị tên mô hình, và phiên tác vụ của bot hiển thị dưới dạng một thẻ kết quả duy nhất.
- Đã thay đổi phản hồi lập trình xuất hiện theo từng từ, các nhóm công cụ đã hoàn thành được gọi tên ở thì quá khứ và dòng trạng thái ở cuối cùng.
- Đã thay đổi nhà cung cấp tùy chỉnh để hiển thị tên đã đăng ký trong bộ chọn mô hình, mức dùng, quy trình và thông báo.
- Đã thay đổi các trình kết nối có nhiều tài khoản, chẳng hạn như ba tài khoản Gmail, hiển thị thành một hàng và một biểu tượng duy nhất.
- Đã thay đổi thao tác chạm vào thông báo để mở phiên tại tin nhắn mới nhất.
- Đã thay đổi các tab trình duyệt trên điện thoại để ghép nối trực tiếp thay vì hiển thị hướng dẫn Thêm vào màn hình chính.
- Đã đổi biểu tượng thông báo Android thành biểu tượng Mixdog.

### Sửa lỗi

- Đã sửa lỗi cuộn lên trên điện thoại bị dừng giữa chừng hoặc giật nhảy khi tải các tin nhắn cũ hơn.
- Đã sửa lỗi chạm và kéo không tới bảng trình duyệt khi dùng Mixdog từ xa trên iPhone hoặc iPad.
- Đã sửa lỗi mất báo cáo agent, kết quả công cụ và các công cụ MCP kết nối muộn sau khi cuộc trò chuyện được nén.
- Đã sửa lỗi cuộc trò chuyện ngừng cuộn theo phản hồi dài, hoặc dừng cuộn theo khi nhấn vào văn bản.
- Đã sửa lỗi dấu chấm chưa đọc vẫn giữ nguyên trên cuộc trò chuyện đang xem trong bảng bên.
- Đã sửa lỗi chỉnh sửa tin nhắn trước đó làm mất tệp đính kèm và tua lại bỏ qua lịch sử phía sau (#186).
- Đã sửa lỗi các cuộc trò chuyện đang mở không nhận biết các agent vừa được bật hoặc tắt (#184).
- Đã sửa lỗi phản hồi bị dừng tại giới hạn đầu ra và bộ đánh giá mức suy luận bị lỗi vẫn giữ nguyên trạng thái lỗi (#183).
- Đã sửa lỗi bot đã bị xóa vẫn tiếp tục làm việc trong phòng và cuộc trò chuyện (#180).
- Đã sửa lỗi bot vượt qua giới hạn giao tiếp giữa các bot bằng cách chuyển tiếp qua các tác vụ nền.
- Đã sửa lỗi sao lưu cài đặt thất bại làm đẩy sớm các bản sao lưu tốt ra ngoài (cảm ơn @22nsuk).
- Đã sửa lỗi Windows Computer Use bị mất các phần tử màn hình trong khi chụp ảnh nhanh (#173, cảm ơn @22nsuk).
- Đã sửa lỗi sắp xếp bộ nhớ từ chối câu trả lời của bộ phân loại khi liệt kê phạm vi hàng (#170, cảm ơn @134634623).
- Đã sửa lỗi đưa các thay đổi Git vào vùng chờ đối với các tệp không phải UTF-8 (#177).
- Đã sửa lỗi linh vật không hiển thị khi hình ảnh không có kích thước.

## v1.3.2 - 2026-10-21

Đã thêm giao diện và skin hình ảnh, lớp phủ bot chính và chuyển đổi quy trình cùng chế độ giao việc ngay trong cuộc trò chuyện, cùng chữ ký mã nguồn Windows và các bản sửa lỗi toàn diện về nén, phê duyệt và tệp đính kèm.

### Tính năng mới

- **Giao diện** — Đã thêm Cài đặt → Giao diện để chọn Hệ thống, Tối hoặc Trắng, một trong bốn skin hình ảnh động, ảnh của riêng bạn hoặc video ngắn, cùng phông chữ và kích cỡ văn bản trên cùng một màn hình.
- **Lớp phủ bot chính** — Đã thêm bot chính xuất hiện phía trên ô nhập của ứng dụng PC, hiển thị câu trả lời trong bong bóng tự động lật trang cho các câu trả lời dài; nhấp vào đó để gửi tin nhắn hoặc nhấp chuột phải để chỉnh kích cỡ, ghim vị trí và cài đặt. Chọn bot trong Cài đặt → Bot.
- **Mô hình dự phòng** — Đã thêm mô hình dự phòng cho Lead, bot chính và hồ sơ bot, tự động chuyển sang mô hình tiếp theo khi một mô hình đạt đến giới hạn sử dụng.
- **Chuyển đổi quy trình và giao việc** — Đã thêm tính năng chuyển đổi quy trình và chế độ giao việc từ menu mô hình trong cuộc trò chuyện; áp dụng từ lượt tiếp theo chỉ cho riêng cuộc trò chuyện đó.
- **Nén thông minh** — Đã thêm Cài đặt → Ngữ cảnh → "Mô hình tóm tắt nén" với các tùy chọn Thông minh, Maintainer hoặc Mô hình cuộc trò chuyện. Thông minh là mặc định.
- **Mức suy luận tự động cơ sở** — Đã thêm Cài đặt → Chung → "Mức suy luận tự động cơ sở" để chọn mức suy luận mà Tự động căn cứ vào.
- **Tạo hình ảnh** — Đã thêm tính năng tạo hình ảnh trong Studio với các mô hình hình ảnh OpenRouter và NanoGPT.
- **Vị trí bảng bên** — Đã thêm tùy chọn trong Cài đặt → Chung để đặt bảng bên ở bên phải, bên dưới hoặc tự động.
- **Bố cục trang bot** — Đã thêm thao tác kéo bot để sắp xếp lại thứ tự, hiện hoặc ẩn bot chính, bot, phòng và agent từ menu `…`, và một nơi tập trung cho các tác vụ đang chạy.

### Thay đổi

- Trình cài đặt và ứng dụng Windows hiện đã được ký mã nguồn, giúp giảm các cảnh báo bảo mật của Windows và cảnh báo sai từ phần mềm diệt virus.
- Phê duyệt browser-use đã chuyển từ cửa sổ hệ điều hành sang thẻ phê duyệt trong cuộc trò chuyện, và tải tệp lên hiện cũng yêu cầu xác nhận.
- Thẻ phê duyệt hiện hiển thị bot yêu cầu và câu hỏi một dòng, từ chối chỉ với một lần nhấp và không bao giờ tự động từ chối khi đang chờ.
- Yêu cầu phê duyệt từ agent phụ hiện cũng xuất hiện trong cuộc trò chuyện chính, cùng với "Mở phiên" để chuyển ngay đến đó.
- Hồ sơ bot hiện liệt kê các mục được đặt thành "Luôn cho phép" và cho phép chuyển từng mục về lại "Hỏi lại".
- Lịch trình và webhook hiện chỉ hỏi một lần khi lưu và không hỏi lại trong khi chạy; thanh toán và xóa vĩnh viễn không bao giờ chạy khi không giám sát.
- Điện thoại được liên kết hiện chỉ có thể thu hẹp, không bao giờ mở rộng, quyền hạn và trình kết nối của bot.
- Bot bị tắt vẫn hiển thị trên trang Bot ở trạng thái "Tắt" để có thể bật lại, và có thể ẩn khỏi thanh bên một cách riêng biệt (#153).
- Agent phụ hiện mở rộng bằng cách nhấp vào khuôn mặt hoặc nhấp chuột phải chọn "Hiện agent phụ" thay vì nhấp vào mũi tên.
- Bộ chọn mô hình đã bỏ công tắc "Suy luận tự động" và liệt kê Tự động ở đầu danh sách mức suy luận.
- Bộ chọn mô hình hiện mở ngay bên dưới hàng của nó, và các nhà cung cấp tùy chỉnh hiển thị tên bạn đã đặt.
- Đã điều chỉnh các phòng bot để bot trò chuyện tự nhiên hơn thay vì đồng ý với nhau mọi lúc; khi không có mô hình Maintainer, mỗi bot được nhắc đến sẽ trả lời một lần.
- Tin nhắn giữa các bot hiện hiển thị bot gửi và bot nhận, đồng thời giới hạn qua lại liên tục giữa các bot tối đa ba lượt trao đổi.
- Thông báo trả lời của bot trên PC và điện thoại hiện sử dụng tên của bot hoặc phòng làm tiêu đề.
- Nút Git của ô nhập hiện mở tab Git, nơi "Tạo PR", "Commit · đẩy" và "Tạo commit" đều có nút "Chạy" riêng.
- Thẻ kết thúc tác vụ hiện chỉ hiển thị hình thu nhỏ của các tệp được liên kết trong câu trả lời hoặc mở trong bảng bên.
- Đã thay đổi thao tác cuộn để khung xem chỉ di chuyển khi bạn cuộn và tiếp tục cuộn theo các câu trả lời mới khi bạn chạm đáy; các câu trả lời dài gửi đến cùng lúc bắt đầu hiển thị từ dòng đầu tiên.
- Máy chủ MCP phản hồi chậm chỉ làm trễ câu trả lời đầu tiên tối đa 3 giây; các công cụ kết nối sau đó sẽ khả dụng từ lượt tiếp theo.
- Đã thay đổi câu trả lời phát trực tuyến để xuất hiện từng bước nhỏ kèm hiệu ứng mờ dần ngắn cho các từ mới, giúp văn bản không còn bị bật lên theo từng khối.
- Đã thêm tính năng ghim agent trên trang bot từ menu chuột phải và tùy chọn "Giữ các agent đã hoàn tất" trong menu `…` cho 1 giờ, 1 ngày, 7 ngày hoặc Vĩnh viễn.
- Đã thêm "Không giới hạn" vào tính năng tự động dọn dẹp các phiên không hoạt động.
- Đã điều chỉnh dòng mã thông báo và chi phí trong cửa sổ agent để giữ vị trí ngay từ đầu, giúp khung xem không còn bị dịch chuyển.
- Đã điều chỉnh hướng dẫn của công cụ setup để AI có thể đặt dòng kích hoạt kỹ năng (`when_to_use`) khi tạo hoặc chỉnh sửa kỹ năng.

### Sửa lỗi

- Đã sửa lỗi cuộc trò chuyện Anthropic có hình ảnh hoặc tệp PDF lớn liên tục thất bại với "attachmentReference: Extra inputs are not permitted".
- Đã sửa lỗi đính kèm nhiều tệp PDF làm nghẽn cuộc trò chuyện do vượt quá ngữ cảnh; các tệp đính kèm lớn vẫn nằm trên PC này và chỉ đọc các phần cần thiết (#150).
- Đã sửa lỗi văn bản có định dạng sao chép từ Word, Excel hoặc trình duyệt bị đính kèm dưới dạng hình ảnh (#135).
- Đã sửa lỗi các tệp đính kèm chưa gửi bị biến mất sau khi chuyển sang xem phiên khác (#139).
- Đã sửa lỗi mô hình và mức suy luận của Lead bị thay đổi mỗi khi mở một tác vụ mới (#149).
- Đã sửa lỗi Claude Opus 5.5 trả lời bằng tiếng Anh thay vì tiếng Hàn ở cuối các tác vụ dài; câu trả lời cuối cùng của Lead và bot hiện xuất bằng tiếng Hàn.
- Đã sửa lỗi tệp cài đặt và tài khoản bị hỏng sau khi tắt đột ngột dẫn đến mất đăng nhập và cấu hình; hiện đã được khôi phục từ bản sao hợp lệ gần nhất (#151).
- Đã sửa lỗi tạo hoặc chỉnh sửa tệp trong các thư mục đồng bộ như NAVER MYBOX thất bại với mã EPERM (#138).
- Đã sửa lỗi danh sách mô hình bị trống sau khi đăng nhập vào OpenCode Go (#141).
- Đã sửa lỗi quá trình cài đặt engine code-tidy bị gián đoạn bị kẹt và không bao giờ cài đặt lại; hiện đã báo cáo lỗi và cài đặt lại theo từng engine (#152).
- Đã sửa lỗi lưu nhà cung cấp tùy chỉnh có danh sách mô hình tải chậm bị thất bại do hết thời gian chờ.
- Đã sửa lỗi bắt đầu một tác vụ mới quay trở về màn hình trống.
- Đã sửa lỗi danh sách agent phụ đã hoàn thành bị biến mất sau khi khởi động lại ứng dụng hoặc dịch vụ nền.
- Đã sửa lỗi agent phụ trong công việc do bot chính bàn giao báo cáo câu trả lời tạm thời làm kết quả trước khi hoàn thành.
- Đã sửa lỗi các tác vụ đang chờ phê duyệt hiển thị như bị dừng hoặc bị ngắt do hết thời gian chờ.
- Đã sửa lỗi agent phụ áp dụng cài đặt ngữ cảnh, mức suy luận và tốc độ của cuộc trò chuyện chính mà bỏ qua cài đặt Maintainer.
- Đã sửa lỗi câu trả lời dài gửi đến cùng lúc trông bị trắng và mờ trong giây lát.
- Đã sửa lỗi đầu vào trong hàng đợi đã dừng bị chạy lại sau khi khôi phục (#142, cảm ơn @22nsuk).
- Đã sửa lỗi các tác vụ shell chưa được xác nhận thoát vẫn bị coi là đã hoàn thành (#133, cảm ơn @22nsuk).
- Đã sửa lỗi các tác vụ đang chạy bị mất chế độ bảo vệ khi bản ghi không gian làm việc bị hỏng (#117, cảm ơn @22nsuk).
- Đã sửa lỗi các mô hình Cursor làm mất ID lệnh gọi công cụ và quá trình chuyển giao công cụ bị kẹt không bao giờ kết thúc (#156, cảm ơn @22nsuk).
- Đã sửa lỗi chỉ báo đang gõ không bao giờ kết thúc trong phòng bot và tin nhắn gửi giữa lúc đang trả lời bị thất lạc.
- Đã sửa lỗi thông báo "results omitted" không xuất hiện trong cuộc trò chuyện của bot khi tích tụ nhiều kết quả quy trình.
- Đã sửa lỗi số lượng chưa đọc trong danh sách Bot tính gộp cả các lệnh gọi công cụ.
- Đã sửa lỗi thông báo hoàn thành của các phiên khác không xuất hiện khi ứng dụng đang hiển thị trên màn hình.
- Đã sửa lỗi danh sách phiên bị nhảy trên điện thoại khi thứ tự thay đổi trong khi cuộn, và các bảng cài đặt trên iPhone không đóng khi chạm ra ngoài.
- Đã sửa lỗi các liên kết địa chỉ email trong câu trả lời không có phản hồi khi nhấp vào.
- Đã sửa lỗi các hook PreToolUse bị bỏ qua trong các phiên mở lại sau đó, chẳng hạn như lượt theo dõi của một agent (#161).
- Đã sửa lỗi đăng nhập GitHub bị kẹt ở "Đang bắt đầu đăng nhập GitHub…" (#162).
- Đã sửa lỗi mức suy luận vẫn hiển thị Tự động sau khi bạn chọn một mức khác (#131).
- Đã sửa lỗi nút toàn màn hình của video trong bảng bên không hoạt động (#160, cảm ơn @Deno2026).
- Đã sửa lỗi ứng dụng hiển thị "Object has been destroyed" khi đóng cửa sổ trong lúc lớp phủ bot chính đang bật.
- Đã sửa lỗi lệnh Git chậm khiến ứng dụng kết nối lại với dịch vụ nền và tạm thời mất các cập nhật phiên trực tiếp.

## v1.3.1 - 2026-10-20

Bản vá ổn định cho các sự cố phát hiện từ bản 1.3.0, cùng bộ đánh giá mức suy luận được nâng cấp.

Chúng tôi rất tiếc vì bản cập nhật 1.3.0 đã đặt lại một số dữ liệu quy trình công việc của một số người dùng.

### Thay đổi

- Đã thay đổi tin nhắn gửi trong lúc tác vụ đang chạy để hiển thị ngay trong cuộc trò chuyện, kèm theo **Gửi ngay** cho đến khi chúng được đọc; hàng đợi phía trên trình soạn thảo đã được gỡ bỏ.
- Đã thay đổi thẻ phê duyệt cho hành động gửi ra ngoài để chỉ xuất hiện khi bot gửi, đăng hoặc xóa; các phiên lập trình sẽ không hỏi nữa.
- Đã thay đổi bot chính và Lead để duy trì các mô hình riêng biệt, và việc gửi khi chưa có mô hình sẽ mở bộ chọn mô hình thay vì tự động chọn một mô hình.
- Đã thay đổi bot và agent để chuyển tiếp tệp đính kèm và tệp đã tạo khi bàn giao công việc cho nhau.
- Đã thay đổi thẻ visualize thành một thẻ cho mỗi tác vụ, tập hợp các trang đã mở dưới dạng hình thu nhỏ.
- Đã thay đổi các hộp thoại xác nhận chẳng hạn như xóa từ mặc định của Windows sang các hộp thoại phù hợp với chủ đề ứng dụng.
- Đã gỡ bỏ bộ chọn mô hình và chỉ báo ngữ cảnh khỏi trình soạn thảo phòng bot.
- Đã thay đổi GitHub để không còn là một bộ kết nối; tính năng này sử dụng trực tiếp GitHub CLI đã đăng nhập.
- Đã điều chỉnh thông báo lỗi để hiển thị lỗi rõ ràng thay vì thông báo thô khi mô hình không khả dụng hoặc khóa không hợp lệ.
- Đã điều chỉnh kiểu đầu ra để câu trả lời chọn đoạn văn, bảng hoặc danh sách phù hợp với nội dung.
- Đã thay đổi tok/s của trình soạn thảo để tính cả thời gian chờ token đầu tiên, khớp với cửa sổ Mức sử dụng.
- Đã thay đổi mức suy luận tự động để sử dụng bộ đánh giá suy luận tự động v7, cho kết quả phù hợp với xếp hạng tham chiếu thường xuyên hơn so với v6.

### Sửa lỗi

- Đã sửa lỗi lưu tùy chọn mô hình của Lead thất bại với "model selection contains an unsupported field" (#132).
- Đã sửa lỗi các cuộc trò chuyện với bot thất bại với "provider message prefix changed outside compaction".
- Đã sửa lỗi mô hình Lead bị trống sau khi cập nhật lên 1.3.0; giờ đây nó sẽ lấy mô hình bạn đã sử dụng gần nhất trong tác vụ mới, và các bot vẫn giữ mô hình đã trò chuyện cùng.
- Đã sửa lỗi các agent tùy chỉnh cũ hiển thị dưới dạng bot sau khi cập nhật lên 1.3.0.
- Đã sửa lỗi tính cách của bot chính bị rò rỉ vào các phiên lập trình.
- Đã sửa lỗi bot chính không báo cáo lại sau khi bàn giao công việc cho phiên khác; các báo cáo giờ đây vẫn tiếp tục sau khi khởi động lại.
- Đã sửa lỗi các phiên tác vụ của agent do bot chính tạo mở ra với mô hình trống ("Chọn mô hình").
- Đã sửa lỗi việc chuyển sang trang Bot thay thế vùng chính bằng cuộc trò chuyện của bot chính.
- Đã sửa lỗi trình soạn thảo không nhận dữ liệu nhập sau khi xóa một phòng bot.
- Đã sửa lỗi các agent không chuyển sang mô hình tiếp theo khi mô hình đầu tiên đạt giới hạn sử dụng.
- Đã sửa lỗi điện thoại tải vô tận khi PC được kết nối đang tắt; giờ đây nó thông báo không thể kết nối và cho phép bạn thử lại (#134).
- Đã sửa lỗi cuộn trên điện thoại bị dừng hoặc giật khi tải các tin nhắn trước đó.
- Đã sửa lỗi bảng visualize mở chậm trên điện thoại.
- Đã sửa lỗi Gemini 4 Argon thất bại với mã 404 khi đăng nhập bằng Antigravity.

## v1.3.0 - 2026-10-20

Bổ sung hệ thống bot, hỗ trợ thêm nhiều trình kết nối như Gmail qua mật khẩu ứng dụng, và cải thiện độ ổn định của ứng dụng.

### Tính năng mới

- **Trò chuyện với bot** — Đã thêm trò chuyện với bot theo phong cách tin nhắn với luồng chính cố định, hồ sơ bot có thể tùy chỉnh và bot chính mặc định Mixy.
- **Phòng nhóm** — Đã thêm các phòng nhóm nơi nhiều bot cùng cộng tác, hỗ trợ nhắc đến bằng `@`, định tuyến tệp đính kèm đến các bot được chỉ định và điều phối nhẹ nhàng thông qua mô hình Maintainer.
- **Thẻ phê duyệt cho hành động gửi ra ngoài** — Đã thêm thẻ phê duyệt cho việc gửi tin nhắn, email, bài đăng, thanh toán và xóa vĩnh viễn, hiển thị chi tiết chính xác trước khi thực hiện.
- **Quy trình trong trò chuyện bot** — Đã thêm tính năng chạy lịch trình và webhook dưới dạng các lượt phản hồi ngay trong cuộc trò chuyện của bot sở hữu.
- **Hướng dẫn thiết lập** — Đã thêm hướng dẫn thiết lập lần đầu với đề xuất mô hình theo từng vai trò và phát hiện gói đăng ký.
- **Trình kết nối** — Đã thêm trình kết nối tới các dịch vụ bên ngoài, bao gồm Gmail qua mật khẩu ứng dụng, để bot có thể làm việc với tài khoản của bạn.

### Thay đổi

- Đã thay đổi trình soạn thảo trên máy tính thành thanh nhập một dòng mở rộng theo các lời nhắc dài hơn.
- Đã thay đổi danh sách phiên dài và bản ghi chép dài để cuộn mượt mà hơn.
- Đã thay đổi chế độ xem khác biệt của phiên để thu gọn các dòng không đổi và bỏ các biểu ngữ tệp bị thiếu.
- Đã thay đổi bản cập nhật ứng dụng điện thoại để tải xuống trong nền, kèm trạng thái hiển thị trong Cài đặt và thanh hoạt động.
- Đã điều chỉnh bảng bên visualize để mở rộng trong cùng phạm vi với bảng trình duyệt.
- Đã thay đổi các quy trình để lược bỏ các trường mô hình và luồng công việc riêng, chuyển sang dùng cài đặt của bot sở hữu.

### Sửa lỗi

- Đã sửa lỗi cuộn bản ghi chép trên điện thoại bị dừng khi một từ đang truyền phát hoàn tất hiệu ứng mờ dần trong lúc kéo.
- Đã sửa lỗi tin nhắn đang chờ và tệp đính kèm bị mất hoặc bị bỏ qua sau khi khởi động lại (#119, cảm ơn @22nsuk).
- Đã sửa lỗi cài đặt được khôi phục từ bản sao lưu cũ khi hai lần lưu trùng thời điểm (#120, cảm ơn @22nsuk).
- Đã sửa lỗi lệnh shell bị coi là đã xong dù tiến trình con vẫn chạy sau khi khởi động lỗi hoặc bị hủy (#124, cảm ơn @22nsuk).
- Đã sửa lỗi tìm kiếm liệt kê cùng một tệp hai lần với cách viết đường dẫn khác nhau (#118, cảm ơn @22nsuk).
- Đã sửa lỗi danh sách phiên bị nhảy khi đánh dấu yêu thích, bỏ yêu thích hoặc xóa một phiên (#129, cảm ơn @oh1701).

### Khác

- Đã cập nhật bản dịch giao diện trên tất cả các ngôn ngữ được hỗ trợ.

## v1.2.6 - 2026-10-18

Ứng dụng máy tính hiện tiêu tốn ít tài nguyên hơn khi nhàn rỗi và chuyển đổi phiên nhanh hơn, các lệnh shell sẽ chuyển sang chạy ngầm sau 60 giây, cùng với tính năng quản lý mô hình và đăng nhập OpenCode Go mới.

### Tính năng mới

- **Quản lý mô hình** — Đã thêm trang Cài đặt để yêu thích và ẩn các mô hình, cùng với menu chuột phải trong bộ chọn mô hình.
- **Đăng nhập OpenCode Go** — Đã thêm tính năng đăng nhập vào OpenCode Go bằng tài khoản OpenCode; thay thế khóa API cũ.

### Thay đổi

- Đã thay đổi ứng dụng máy tính để sử dụng ít CPU hơn khi nhàn rỗi và chuyển đổi phiên nhanh hơn.
- Đã thay đổi shell để chuyển lệnh sang chạy ngầm sau 60 giây; thông báo hoàn tất hiện bao gồm mã thoát và đầu ra.
- Đã thay đổi danh sách nhà cung cấp để hiển thị lý do mô hình không tải được thay vì danh sách trống, và thêm liên kết khóa API cho các nhà cung cấp đã kết nối.
- Đã thay đổi việc lưu trữ hoặc xóa phiên đang bận để yêu cầu xác nhận trước (#109).
- Đã thay đổi các câu trả lời để đọc ngắn gọn hơn và nhóm kết quả, nguyên nhân và quyết định; các bảng hiện tự xuống dòng thay vì cuộn ngang.

### Sửa lỗi

- Đã sửa lỗi backend bị treo khi tải nhiều agent và tự khởi động lại, làm gián đoạn các agent đang chạy.
- Đã sửa lỗi thao tác hủy vẫn để các tiến trình con và máy chủ tiếp tục chạy (#115).
- Đã sửa lỗi văn bản dán dài khó đọc hoặc chỉnh sửa (#110), và lỗi khi nhập ký tự `/` đơn lẻ trong trình soạn thảo (cảm ơn @oh1701).
- Đã sửa lỗi hộp thoại xác nhận shell đẩy các nút ra ngoài màn hình (#114) và các thư mục `.git` trống chặn tác vụ (#108).
- Đã sửa lỗi tổng mức sử dụng agent bỏ sót các agent đã đóng (#99, cảm ơn @22nsuk).
- Đã sửa lỗi mất tệp đính kèm trong khi tải và một agent bị lỗi đánh dấu toàn bộ tab phiên của nó là thất bại.
- Đã sửa lỗi mọi lượt đều thất bại với "Workspace activity cannot be verified" sau khi sự cố làm hỏng sổ cái không gian làm việc.
- Đã sửa lỗi thời gian hồi tài khoản đã hết hạn không thử lại (#106), sao lưu cài đặt làm mất bản gốc (#105) và lịch sử sử dụng không thể đọc được chặn tính tổng (#103), cảm ơn @22nsuk.

## v1.2.5 - 2026-10-18

Điện thoại giờ đây kết nối nhanh hơn và không có cửa sổ bật lên, ứng dụng trên máy tính không còn bị chậm khi chạy nhiều agent, và câu trả lời phát trực tuyến hiển thị mượt mà hơn.

### Thay đổi

- Đã thay đổi kết nối điện thoại để tự động kết nối lại mà không cần cửa sổ bật lên hay đếm ngược; một dấu chấm nhỏ chỉ xuất hiện khi mất kết nối trong thời gian dài.
- Đã thay đổi phản hồi phát trực tuyến để xuất hiện từng từ một với hiệu ứng mờ dần mềm mại, không bị nhảy do Markdown chưa hoàn chỉnh; các khối mã xuất hiện cùng nội dung.
- Đã thay đổi trạng thái agent để hiển thị Xong cho đến khi bạn mở kết quả, sau đó là Đang chờ.
- Đã thay đổi menu nhánh để mở từ nút `…` hoặc nhấp chuột phải; trên điện thoại, nhấn giữ vào một nhánh.
- Đã thay đổi các trang visualize trên điện thoại để mở trực tiếp mà không cần lời nhắc Run, giống như trên máy tính.
- Đã điều chỉnh bảng mức sử dụng và phần tóm tắt trên đảo trình soạn thảo để giữ nguyên chiều cao trong khi tải số liệu.
- Đã thay đổi mã QR cài đặt Android để tải ứng dụng trực tiếp.

### Sửa lỗi

- Đã sửa lỗi tin nhắn đã gửi và câu trả lời không xuất hiện trong cuộc trò chuyện sau khi ứng dụng khởi động lại cho đến khi được mở lại (#113, cảm ơn @oh1701).
- Đã sửa lỗi ứng dụng trên máy tính tạm dừng khoảng một giây mỗi lần khi có hơn 256 phiên agent tồn tại.
- Đã sửa lỗi các yêu cầu từ điện thoại phải chờ sau các thao tác đọc Git và mức sử dụng chậm trên máy tính.
- Đã sửa lỗi điện thoại bị ngắt kết nối khi máy tính đang bận, và kết nối đầu tiên sau khi mở ứng dụng mất hơn 10 giây.
- Đã sửa lỗi điện thoại mãi ở trạng thái "Allowed. Connecting…" hoặc hiển thị "Request expired" sau khi máy tính đã phê duyệt.
- Đã sửa lỗi điện thoại yêu cầu phê duyệt lại khi khởi chạy sau khi thông tin đăng nhập đã lưu bị mất.
- Đã sửa lỗi điện thoại hiển thị như đã kết nối trong khi máy tính đang khởi động lại, khiến mọi tin nhắn đều bị hết thời gian chờ.
- Đã sửa lỗi điện thoại đã ghép nối bị ngắt kết nối vĩnh viễn khi máy tính không đọc được danh tính kết nối của mình.
- Đã sửa lỗi một lần kiểm tra đường dẫn tệp chậm làm nghẽn mọi yêu cầu khác từ điện thoại.
- Đã sửa lỗi cuộn lên trong các cuộc trò chuyện dài bị gián đoạn trong khi tải tin nhắn cũ hơn (#104).
- Đã sửa lỗi cuộc trò chuyện bị kéo ngược xuống khi cuộn lên trên điện thoại trong lúc câu trả lời đang được truyền.
- Đã sửa lỗi các biểu tượng bị chồng chéo trên tab tệp và thông báo lỗi tải xuống lặp lại.

## v1.2.4 - 2026-10-17

Bản cập nhật bao gồm kiểm soát phiên agent và gán mô hình dự phòng, tự động chuẩn bị worktree, tối ưu hóa đầu ra harness và cải thiện hiệu năng tổng thể.

### 1. Cải tiến harness: giảm lượng đầu ra, tinh chỉnh kiểu hiển thị và ổn định chung

- Đơn giản hóa báo cáo hoàn thành của agent cùng thẻ câu hỏi, đồng thời giảm bớt đầu ra của các công cụ Git, tìm kiếm và GitHub để tiết kiệm token.
- Ổn định quy trình dọn dẹp tiến trình shell chạy ngầm và công cụ bên ngoài, cải thiện tiêu chí nhận diện agent không phản hồi trong các tác vụ dài.

### 2. Cải tiến công cụ tạo phương tiện

- Nâng cao tính ổn định khi tạo hình ảnh ChatGPT, hỗ trợ nền trong suốt và cho phép ghim mô hình ưu tiên theo từng loại phương tiện.

### 3. Gán mô hình dự phòng cho agent

- Bổ sung hỗ trợ các mô hình dự phòng chuyển đổi theo thứ tự khi mô hình chính gặp lỗi, đồng thời cho phép chỉ định trực tiếp mô hình khi khởi chạy agent phụ (#86).

### 4. Cải tiến tính năng worktree

- Tự động chuẩn bị cài đặt gói và thiết lập môi trường khi tạo worktree mới, đồng thời nâng cao tốc độ phản hồi của menu nhánh.

### 5. Ổn định gọi công cụ theo nhà cung cấp

- Sửa lỗi xử lý suy nghĩ của Claude trên Antigravity, bổ sung hiển thị mức sử dụng và tăng cường độ tin cậy khi suy luận cũng như gọi công cụ trên gateway tùy chỉnh (#79, #94, cảm ơn @22nsuk and @sukjong2002).
- Ổn định kết nối và cơ chế thử lại của Antigravity, cải thiện khả năng thực thi công cụ trong môi trường tương thích Cursor và OpenAI.
- Bổ sung khả năng kiểm tra trực tiếp trạng thái các nhà cung cấp đã đăng ký trên PC ngay từ cửa sổ SSH từ xa (#77, cảm ơn @22nsuk).
- Cải thiện nén yêu cầu Anthropic và ChatGPT với cơ chế dự phòng an toàn để tăng tốc thời gian bắt đầu phản hồi.

### 6. Làm mới quản lý phiên agent

- Thay đổi để các agent đã hoàn thành lưu lại trên bảng điều khiển trong 1 giờ, khôi phục tóm tắt số lượng tác vụ theo trạng thái và thông báo chờ.

### 7. Hỗ trợ agent chính quản lý phiên

- Bổ sung khả năng để agent chính xem danh sách và nội dung các phiên khác, trực tiếp quản lý phiên bằng cách gửi tin nhắn, hủy hoặc xóa phiên.

### 8. Tối ưu hóa hiệu năng từ xa và trên máy tính

- Kết nối lại từ xa giờ đây nhanh chóng đồng bộ các nội dung bị lỡ, cải thiện độ mượt của văn bản phản hồi và tốc độ chuyển đổi phiên trên thiết bị di động.
- Cho phép mở lại trực tiếp 2 phiên gần nhất trên thiết bị di động và sửa lỗi ứng dụng bị treo ở màn hình khởi động.
- Tối ưu hóa bảng điều khiển máy tính, thanh bên, chuyển đổi phiên cùng màn hình trình soạn thảo và cài đặt để mở nhanh và mượt mà hơn.

### 9. Cải tiến tính năng tải xuống ứng dụng từ xa

- Hỗ trợ tải xuống thư mục dạng ZIP đã loại bỏ các tệp không cần thiết trên ứng dụng web từ xa, mở rộng phạm vi tệp có thể tải xuống qua liên kết trong cuộc trò chuyện.
- Cải thiện khả năng lưu tệp và bật thông báo trên thiết bị di động (tính năng lưu tệp trên Android/iOS sẽ áp dụng sau khi cập nhật ứng dụng).

### 10. Các bản sửa lỗi khác và cải tiến nhỏ

- Gỡ bỏ giới hạn số lượng cuộc gọi và giới hạn tốc độ đối với kết nối mô hình SSH từ xa (#101).
- Tự động tiếp tục các Goal bị tạm dừng khi mức sử dụng được đặt lại, sửa nhiều lỗi trong bảng thay đổi và hiển thị trạng thái lệnh.
- Sửa lỗi trình duyệt nội bộ bị chặn khi đăng nhập Google và qua các bước kiểm tra bot (#102).

## v1.2.3 - 2026-10-16

Kể từ khi ra mắt, số lượng người dùng Mixdog đã vượt xa dự kiến của chúng tôi và chúng tôi vô cùng biết ơn vì điều đó. Một số phần vẫn chưa thực sự ổn định và chúng tôi đang khắc phục chúng nhanh nhất có thể. Các issue và pull request của các bạn đã góp phần định hình phần lớn bản phát hành này. Nếu gặp sự cố, vui lòng cho chúng tôi biết tại **Cài đặt → Giới thiệu → Phản hồi**.

Bạn mới sử dụng tính năng suy luận tự động? Một mô hình đánh giá nhỏ trên PC sẽ chọn mức độ suy nghĩ của mô hình cho từng tin nhắn và bước thực hiện. Hãy tìm hiểu cách thức hoạt động và kết quả trên Terminal-Bench 2.1 trong [Mức độ suy luận tự động](https://github.com/tribgames/mixdog/blob/main/docs/auto-reasoning-effort.md).

Đã thêm tính năng chuyển đoạn chat sang worktree từ đảo trình soạn thảo, truyền văn bản phát trực tuyến mượt mà hơn và dịch vụ nền nhanh hơn, đáng tin cậy hơn.

### Tính năng mới

- **Worktree từ thanh nổi** — Đã thêm mục nhánh vào thanh nổi ô nhập để chuyển đoạn chat sang worktree, đồng thời mang theo hoặc giữ lại các thay đổi chưa commit.
- **Thẻ câu hỏi** — Đã thêm thẻ cho các câu hỏi mà agent hỏi bạn trong ứng dụng máy tính để bàn và TUI.
- **`/btw`** — Đã thêm `/btw` để đặt câu hỏi nhanh mà không làm gián đoạn tác vụ hiện tại.
- **Công cụ phiên** — Đã thêm công cụ cho phép agent đổi tên, thu gọn, rẽ nhánh và di chuyển phiên hiện tại (#14, cảm ơn @hyeon1035298).
- **Nhiều PC trên Android** — Đã thêm tính năng chuyển đổi giữa tối đa 16 PC đã lưu trong ứng dụng Android (#83, cảm ơn @yupguni).
- **Khôi phục chỉnh sửa bị gián đoạn** — Đã thêm bảng điều khiển khôi phục hiển thị các chỉnh sửa tệp bị gián đoạn do sự cố và khôi phục hoặc hủy bỏ chúng một cách an toàn (#60, cảm ơn @22nsuk).

### Thay đổi

- Đã thay đổi phản hồi phát trực tuyến để hiển thị mượt mà khi được viết thay vì bùng nổ theo từng dòng.
- Đã thay đổi thao tác thoát, tạo đoạn chat mới và bảng Thay đổi để phản hồi nhanh hơn nhiều.
- Đã thay đổi lược đồ công cụ MCP để được chuyển đổi cho từng nhà cung cấp, giúp các công cụ hoạt động trong các ứng dụng khác cũng hoạt động trong Mixdog; công cụ bị lỗi sẽ được bỏ qua kèm theo thông báo.
- Đã thay đổi tổng mức sử dụng để luôn ẩn khi nhà cung cấp không báo cáo mức sử dụng cho mỗi lệnh gọi (#90, #91, cảm ơn @22nsuk).
- Đã thay đổi thao tác chuyển các thay đổi sang worktree để từ chối các tệp bị Git ẩn khỏi status, giúp không làm mất bất kỳ chỉnh sửa nào.
- Đã thay đổi bản sao lưu cài đặt để duy trì theo từng hồ sơ, giúp cài đặt của một hồ sơ không bao giờ bị hồ sơ khác ghi đè.
- Đã thay đổi dải phiên bản Visualize thành menu Phiên bản, đồng thời thêm tính năng đổi tên tab bằng cách nhấp đúp và làm nổi bật lệnh gạch chéo.
- Đã thay đổi biểu tượng nhà cung cấp thành logo chính thức.
- Đã thay đổi suy luận tự động để chạy trên cả các lộ trình đăng nhập ChatGPT.

### Sửa lỗi

- Đã sửa lỗi các mô hình Claude trên Antigravity gặp sự cố với HTTP 400 do lược đồ công cụ (#80, cảm ơn @ProofPage).
- Đã sửa lỗi nút Nhánh mới trong đoạn chat không hoạt động (#85, cảm ơn @oh1701).
- Đã sửa lỗi các agent mới khởi động không thấy các công cụ MCP ở lượt đầu tiên (#88, cảm ơn @oh1701).
- Đã sửa lỗi dịch vụ nền bị đơ khi xóa các phiên, và các phiên đã xóa hoặc tab của chúng xuất hiện trở lại.
- Đã sửa lỗi cơ sở dữ liệu đôi khi vẫn mở sau khi thoát ứng dụng.
- Đã sửa lỗi tin nhắn đầu tiên sau khi chuyển mô hình của đoạn chat bị lỗi với "Session state changed unexpectedly".
- Đã sửa lỗi nút quay lại trên Android không đóng bảng điều khiển bên phải.
- Đã sửa lỗi tên nhánh trên đảo xuất hiện chậm làm lệch bố cục và các dòng shell nhấp nháy khi lệnh kết thúc.
- Đã sửa lỗi bảng điều khiển bên vẫn mở sau khi tab cuối cùng bị đóng, và bảng điều khiển Visualize vẫn thu gọn khi một nội dung trực quan mở ra.
- Đã sửa lỗi công tắc nhà cung cấp của nhà phát triển hiển thị tắt sau khi bật và lỗi nhà cung cấp tùy chỉnh hiển thị thông báo nội bộ.
- Đã sửa lỗi bản ghi bị nhảy khi trình soạn thảo thay đổi chiều cao.

### Khác

- Đã sửa lỗi bản dựng máy tính để bàn (#89, cảm ơn @22nsuk).

## v1.2.2 - 2026-10-14

Đã thêm đăng nhập OAuth MCP rõ ràng, chuyển đổi mô hình tại chỗ và biểu ngữ giới hạn một dòng.

### Tính năng mới

- **Đăng nhập MCP** — Đã thêm đăng nhập OAuth rõ ràng cho máy chủ MCP với trạng thái, hộp thoại đăng nhập dùng chung, dán từ xa và lệnh TUI (#74, cảm ơn @oh1701).
- **Chuyển mô hình tại chỗ** — Đã thêm tính năng chuyển đổi mô hình của đoạn chat mà không cần bắt đầu phiên mới, và Fork trong menu phiên (#73, #52, cảm ơn @grapefruit0205).
- **Biểu ngữ giới hạn** — Đã thêm biểu ngữ một dòng phía trên trình soạn thảo khi đạt giới hạn; Tiếp tục sẽ đặt trước lần chạy tiếp theo cho thời điểm đặt lại.
- **Menu tệp** — Đã thêm số lượng tệp trên thanh nổi theo dõi các thay đổi chưa commit của phiên, với Xem thay đổi và Xóa lịch sử.
- **Kích thước chữ chat** — Đã thêm cài đặt kích thước chữ chat cho từng thiết bị.

### Thay đổi

- Đã thay đổi số lần thử lại của nhà cung cấp để tuân theo các giới hạn và thời gian chờ riêng của từng nhà cung cấp, hiển thị thời gian chờ còn lại cùng cách hủy.
- Đã thay đổi thông báo lỗi để nêu rõ nguyên nhân cùng bước tiếp theo, và ẩn Thử lại khi việc thử lại không thể giải quyết.
- Đã thay đổi các lệnh shell để duy trì ở chế độ nền trước mặc định 10 giây, tối đa 30 giây, trước khi chuyển sang nền sau.
- Đã điều chỉnh ứng dụng máy tính để bàn, suy luận tự động và dịch vụ nền để giảm thăm dò, kết xuất và bộ nhớ trong các phiên dài.

### Sửa lỗi

- Đã sửa lỗi dịch vụ nền bị đơ từ một đến hai giây mỗi 30 phút.
- Đã sửa lỗi thông báo hoàn thành của Agent bị bỏ qua khi một lượt đã có kết quả đầu ra bị hủy.
- Đã sửa lỗi đảo trình soạn thảo hiển thị các Agent đang chạy thành không hoạt động hoặc đã xong.
- Đã sửa lỗi chuyển đổi phiên bị treo khi chờ quét thay đổi từ các phiên khác.
- Đã sửa lỗi hộp thoại trang trình duyệt rời khỏi ngăn, xác nhận rời trang không hoàn tất và phím tắt sao chép trong trình duyệt bị lỗi.
- Đã sửa lỗi lưu bộ nhớ cache prompt trên các nhà cung cấp Responses tùy chỉnh và các dự án phiên kế thừa không khớp với thanh bên (#70, #75, cảm ơn @sukjong2002).
- Đã sửa lỗi bảng phát trực tuyến bị nhấp nháy, bản ghi bị giật khi một lượt đang hoạt động và thẻ giới hạn vẫn hiển thị sau khi đổi nhà cung cấp.

### Khác

- Đã xóa các hàm trợ giúp không sử dụng (#67, cảm ơn @22nsuk).

## v1.2.1 - 2026-10-14

Đã thêm tính năng nhập cuộc trò chuyện từ Codex và Claude Code, nhà cung cấp Command Code, đề cập kỹ năng bằng `$`, và đã sửa lỗi theo dõi nhập liệu của Computer Use, tập lệnh kỹ năng, suy luận tự động cùng một số lỗi phiên.

### Tính năng mới

- **Nhập cuộc trò chuyện** — Đã thêm Cài đặt > Chung > Nhập cuộc trò chuyện để đưa các đoạn chat Codex và Claude Code trên PC này vào Mixdog.
- **Command Code** — Đã thêm Command Code làm nhà cung cấp đăng nhập bằng tài khoản Command Code của bạn.
- **Chính sách chuyển đổi tài khoản** — Đã thêm Thủ công, Chuyển khi chạm giới hạn và Ưu tiên còn nhiều nhất cho nhà cung cấp có nhiều tài khoản.
- **Đề cập kỹ năng bằng `$`** — Đã thêm `$` trong trình soạn thảo và TUI để chọn kỹ năng và áp dụng cho tin nhắn đó.
- **Thanh sử dụng 5 giờ** — Đã thêm tùy chọn menu sử dụng hiển thị thanh 5 giờ cạnh khoảng thời gian dài nhất trên thanh bên (#66).
- **Thẻ phản hồi trực quan hóa** — Đã thêm thẻ trình soạn thảo cho ghim, lựa chọn và tinh chỉnh trong hàng đợi, cùng ghim trên ảnh, video và vùng kéo.
- **Đóng Goal** — Đã thêm nút để đóng một Goal đã hoàn thành.

### Thay đổi

- Đã thay đổi các máy chủ MCP plugin Claude Code và Codex để tự động kết nối mà không cần bật thủ công, và thêm tải kỹ năng plugin (#58).
- Đã thay đổi danh sách phiên để tải từ cơ sở dữ liệu cục bộ và bộ nhớ đệm giúp mở nhanh hơn.
- Đã thay đổi các kỹ năng trên máy chủ SSH để định tuyến lệnh gọi mô hình qua PC của bạn, giúp máy chủ không cần thông tin xác thực.
- Đã thay đổi việc nhắc đến tệp bằng `@` để liệt kê các thư mục trước.
- Đã thay đổi Muse Code và MiMo sang biểu tượng riêng của chúng.
- Đã thay đổi hình thu nhỏ ảnh đã gửi để tải dưới dạng bản xem trước thu nhỏ trên PC và điện thoại được ghép nối.
- Đã điều chỉnh việc tải công cụ MCP, tìm kiếm tệp và lưu tài khoản để không còn chặn dịch vụ nền trong các phiên dài.
- Đã điều chỉnh chỉ báo tiến độ Goal để luôn hiển thị năm ô.
- Đã điều chỉnh đảo trình soạn thảo nằm cách thẻ prompt 12px và khôi phục các dòng hoạt động công cụ 14px.

### Sửa lỗi

- Đã sửa lỗi Computer Use bị treo với "foreground input observation is unavailable"; thao tác bỏ lỡ nay tính là đầu vào của người dùng, quan sát tự phục hồi và chẩn đoán nêu rõ nguyên nhân (#66).
- Đã sửa lỗi thêm máy chủ SSH trong ứng dụng đã cài đặt bị kẹt ở "Đang kết nối…" vô thời hạn bằng cách đóng gói tệp khóa máy chủ (#69, cảm ơn @victorwon2001).
- Đã sửa lỗi liên kết trong đoạn chat mở trình duyệt trong ứng dụng trên trang `about:blank` trống thay vì liên kết (#63).
- Đã sửa lỗi các tập lệnh kỹ năng đi kèm, bao gồm trình xác thực, bị lỗi trên một số bản cài đặt và shell (#62).
- Đã sửa lỗi các tác vụ mới từng ghi nhớ quy trình đã xóa để khởi động với Default (#64).
- Đã sửa lỗi suy luận tự động không áp dụng trên tuyến Claude trong 1.2.0 và một lần phán đoán chậm khiến các lần tiếp theo bị quá thời gian.
- Đã sửa lỗi nhà cung cấp Gemini, Anthropic, OpenAI và tương thích OpenAI không liệt kê mô hình khi khóa được thêm sau khi khởi động.
- Đã sửa lỗi tin nhắn thứ hai gửi ngay sau khi bắt đầu tác vụ mới mở ra một phiên riêng biệt.
- Đã sửa lỗi cuộn nhanh lên trên ở điện thoại bị khựng lại rồi nhảy vọt lên ở lần chạm tiếp theo.
- Đã sửa lỗi trình chỉnh sửa đổi tên đóng ngay lập tức đối với các phiên xuất hiện ở cả thư mục dự án lẫn mục Gần đây.
- Đã sửa lỗi hình thu nhỏ hiển thị sai ảnh trong các cuộc trò chuyện được khôi phục có nhiều ảnh.
- Đã sửa lỗi các lệnh hook kế thừa cài đặt runtime nội bộ của Mixdog.
- Đã sửa lỗi các lần chạy headless, chẳng hạn như gọi mô hình từ tập lệnh kỹ năng, không thể sử dụng Muse Code hoặc MiMo.
- Đã sửa lỗi hộp thoại xác nhận không xuất hiện khi xóa máy chủ MCP hoặc plugin.
- Đã sửa lỗi runtime ONNX không thể tải trên các PC Windows thiếu runtime Visual C++ bằng cách đóng gói runtime này kèm theo ứng dụng.

### Khác

- Đã rà soát bản dịch trên toàn bộ 11 ngôn ngữ.
- Đã loại bỏ các helper không sử dụng và định dạng lại các bài kiểm thử desktop (#68, cảm ơn @22nsuk).

## v1.2.0 - 2026-10-13

Bản phát hành này giới thiệu bảng thay đổi và thẻ thay đổi theo lượt với các nút hoàn tác và áp dụng lại theo lượt, giữ lại lịch sử cuộc trò chuyện trước đó sau khi nén và bổ sung công cụ trực quan hóa tích hợp cho các bản dựng giao diện và sơ đồ tương tác. Quy trình làm việc từ xa được mở rộng với kết nối máy chủ SSH, các phiên Git worktree riêng biệt, quản lý lệnh shell nền và tải tệp trực tiếp trên điện thoại đã ghép nối. Giao diện cũng mang lại độ tương phản cao hơn, cuộn mượt mà hơn trên thiết bị di động và tổ chức phiên linh hoạt.

### Tính năng mới

- Sau khi cuộc trò chuyện được nén, các tin nhắn, thẻ công cụ và diff trước đó vẫn có thể đọc được phía trên dải phân cách "Hội thoại đã được nén" thay vì biến mất. Chúng chỉ được giữ lại để hiển thị (không bao giờ gửi đến mô hình), tải lại khi cuộn lên sau khi khởi động lại, sử dụng tối đa khoảng 32 MB cho mỗi phiên (các mục cũ nhất được dọn dẹp trước), lọc các giá trị nhạy cảm như lịch sử thông thường và bị xóa cùng với phiên; các phiên tiếp tục sẽ liên kết lại thay vì sao chép. Hoàn tác, áp dụng lại và thử lại không khả dụng cho các lượt trước khi nén.
- Bảng thay đổi mới cung cấp một chế độ xem cuộn duy nhất hiển thị diff của tất cả các tệp đã sửa đổi với các tab bên cạnh: tab "Thay đổi" hiển thị tất cả các tệp, trong khi nhấp vào một tệp trong thẻ lượt sẽ chỉ mở tab của tệp đó. Bảng hoạt động mà không cần Git nhờ sử dụng nhật ký thay đổi riêng của phiên, làm nổi bật cú pháp, ngắt dòng dài thay vì cuộn ngang, thu gọn hoặc mở rộng tệp khi nhấp vào hàng, mở tệp trong tab bằng `↗`, hoàn tác chỉnh sửa tệp bằng `↶` và liệt kê các tệp ngoài dự án ở chế độ chỉ đọc với đường dẫn đầy đủ trong chú giải công cụ. Đóng tab cuối cùng sẽ đóng bảng.
- Thẻ thay đổi dưới mỗi lượt hiển thị số lượng tệp đã thay đổi, tóm tắt diff dòng +N −N, nút xem thay đổi và danh sách các tệp đã sửa đổi.
- Thẻ công cụ được thiết kế lại hiển thị thay đổi do từng chỉnh sửa riêng lẻ tạo ra thay vì tổng tích lũy của lượt, được hiển thị trong cùng một chế độ xem diff như bảng thay đổi, và hiển thị số dòng thêm và bớt ngay khi công cụ đang chạy.
- Công cụ trực quan hóa tích hợp tạo các bản dựng mô phỏng dự án và sơ đồ nội tuyến (Mermaid, SVG, ECharts, HTML và Markdown) trong các tab bảng điều khiển bên chuyên dụng. Bạn có thể kiểm tra phần tử, ghi lại lỗi trang, để lại phản hồi có ghim cùng lựa chọn dữ liệu cho tin nhắn tiếp theo, so sánh và khôi phục các phiên bản, đồng thời xuất thiết kế sang PNG hoặc PDF.
- Các phiên Git worktree cho phép làm việc trên các nhánh độc lập mà không ảnh hưởng đến thư mục làm việc hiện tại. Thẻ nhánh phía trên ô nhập liệu cho phép chọn hoặc tạo nhánh worktree mới khi bắt đầu một tác vụ, với các lần hợp nhất được bảo vệ giúp ngăn ngừa xung đột tồn đọng.
- Kết nối với các máy chủ từ xa qua SSH từ Cài đặt > Kết nối. Mixdog tự động cài đặt trên máy chủ, mở trong cửa sổ riêng với bảng Cổng có chuyển tiếp cổng, trình duyệt tệp từ xa và cửa sổ dòng lệnh, đồng thời ủy quyền các lệnh gọi mô hình qua PC của bạn để không cần lưu thông tin xác thực trên máy chủ.
- Điện thoại đã ghép nối giờ đây có thể tải xuống và chia sẻ các tệp do trợ lý tạo ra và phương tiện được tạo trực tiếp từ các liên kết trong đoạn chat, có hiển thị tiến trình truyền, thử lại và hủy (lưu vào Tải xuống trên Android và bảng chia sẻ trên iOS; với bản cập nhật ứng dụng Android tiếp theo hoặc bản dựng iOS) (#40). Điện thoại đã ghép nối cũng bị giới hạn nghiêm ngặt trong các dự án đã đăng ký và các tệp được tạo trong phiên đó.
- Các lệnh shell nền có thể được dừng trực tiếp từ ứng dụng hoặc từ xa. Các lệnh đã hoàn thành vẫn được liệt kê cho đến khi bị đóng thay vì biến mất ngay lập tức, và bảng công việc trên ô nhập liệu mở rộng nội tuyến để hiển thị các lệnh nền đang chạy cùng với các tác tử với số lượng mã token tích lũy và số lần gọi công cụ.
- Di chuyển phiên sang dự án khác từ menu thanh bên hoặc bằng cách kéo và thả mà không làm thay đổi thư mục trên đĩa; các phiên trong thư mục con và worktree của dự án sẽ tự động được nhóm lại dưới dự án đó.
- Các bảng điều khiển bên trên điện thoại (trình duyệt, cửa sổ dòng lệnh, thay đổi và xem trước) có cùng tiêu đề như trên PC: tab, menu chuyển đổi bảng điều khiển và nút đóng. Trong trình duyệt trên điện thoại, `+` mở một tab mới trong bảng bên của phiên đó, và các tab chuyển đổi cũng như đóng giống như trên PC (yêu cầu ứng dụng PC đã cập nhật).
- Hình ảnh gửi trong đoạn chat vẫn giữ lại hình thu nhỏ sau khi khởi động lại ứng dụng, đồng thời tab tệp HTML và trực quan hóa hiển thị bản xem trước trực quan thực tế của trang được kết xuất cục bộ trong sandbox cô lập không có kết nối mạng đối với các tệp trong dự án.
- Ô nhập liệu liệt kê các tác tử đang chạy theo định dạng tương tự như cửa sổ tác tử và tự động ẩn phần shell khi không có lệnh nền nào đang hoạt động.
- Đóng tab cửa sổ dòng lệnh, trình duyệt hoặc tệp cuối cùng sẽ tự động đóng bảng bên, và mở lại cửa sổ dòng lệnh sẽ khởi tạo một tab mới sạch sẽ (dựa trên #49 bởi @moveju112).
- Thư mục dự án và các phần trên thanh bên vẫn mở theo mặc định và ghi nhớ trạng thái thu gọn, trong khi chọn một phiên trong thư mục bị thu gọn sẽ tự động mở thư mục đó ra. Các phiên cũng có thể được sắp xếp lại bằng cách kéo hoặc sắp xếp theo hoạt động gần đây.
- Ứng dụng Android hiện có thể kiểm tra các bản cập nhật trong nền, tải xuống, xác minh chữ ký và cài đặt trực tiếp các phiên bản mới (với bản cập nhật ứng dụng Android tiếp theo).
- Tính năng suy luận tự động hiện có thể được định cấu hình riêng cho từng lộ trình mô hình trong cài đặt lộ trình và bị vô hiệu hóa đối với các tự động hóa bằng `+noauto`. Trong Cài đặt > Kết nối, bạn cũng có thể gán biệt danh cục bộ tùy chỉnh cho các thiết bị từ xa đã ghép nối.

### Thay đổi

- Màu nhấn sắc nét hơn và độ tương phản văn bản cao hơn; tiêu đề thẻ công cụ và thẻ lượt sử dụng màu xám tinh tế với các khung viền nét mảnh; mã nội tuyến hiển thị dưới dạng khối xám và trích dẫn có đường viền bên trái; văn bản được chọn và số dòng diff đạt độ tương phản 4.5:1 ở cả hai chủ đề.
- Ngăn kéo mở ra không có bóng đổ và làm tối màn hình phía sau 40%.
- Thẻ nhánh và worktree phía trên ô nhập liệu chỉ xuất hiện trong các dự án Git và chỉ trước khi cuộc trò chuyện bắt đầu.
- Số lượng tệp đã sửa đổi trên ô nhập liệu hiện bao gồm toàn bộ phiên thay vì được đặt lại sau mỗi lượt.
- Nút chuyển đổi trực quan hóa đã được xóa khỏi tiêu đề bảng điều khiển; hình ảnh trực quan mở tự động hoặc từ thẻ của chúng trong cuộc trò chuyện.
- Vòng tròn ngữ cảnh chỉ mở khi nhấp chuột, không mở khi di chuột (#48).
- Trên điện thoại, phím Enter chèn dấu ngắt dòng; gửi tin nhắn bằng nút gửi.
- Tin nhắn mờ dần dưới ô nhập liệu thay vì bị cắt đột ngột.
- Các tệp ngoài dự án hiển thị tên của chúng với đường dẫn đầy đủ trong chú giải công cụ thay vì huy hiệu.
- Cuộn mượt mà hơn, đặc biệt là trên Android: cuộc trò chuyện vẽ lại tối đa một lần mỗi khung hình, vòng xoay tải động trên GPU, vị trí cuộn được lưu khi dừng, thao tác chạm không còn bị chặn và hiệu ứng mờ không còn vẽ lại toàn bộ danh sách.
- Các lệnh gọi công cụ MCP áp dụng thời gian chờ thực thi (mặc định 120 giây) mà không bị treo hoặc thử lại các yêu cầu bị hủy, báo cáo sự cố tiến trình stdio kèm theo chi tiết lỗi và hỗ trợ phân trang cho danh sách công cụ dài.
- Tự động dọn các phiên không hoạt động chạy trước khi các tác vụ nền hoàn thành đánh thức cuộc trò chuyện.
- Trên macOS, khởi chạy ứng dụng máy tính để bàn sẽ thêm các thư mục Homebrew vào `PATH` mà không làm mất các mục đường dẫn hiện có.
- Cửa sổ dòng lệnh từ xa trên thiết bị di động có thanh phím chuyên dụng với các phím bổ trợ và phím điều hướng (với bản cập nhật ứng dụng Android tiếp theo hoặc bản dựng iOS).

### Sửa lỗi

- Chạm vào liên kết trong đoạn chat trước đây mở ra trình duyệt trong ứng dụng trống; trang hiện tải bình thường và trên điện thoại bảng trình duyệt mở toàn màn hình (#41).
- Chỉ báo suy nghĩ vẫn hiển thị bằng tiếng Anh cho đến khi ngôn ngữ ứng dụng được tải; hoạt ảnh lấp lánh trên điện thoại đã được khắc phục.
- Thẻ lượt, ô nhập liệu và bảng thay đổi có thể hiển thị số lượng tệp đã sửa đổi không khớp nhau.
- Thao tác cuộn lên lần đầu tiên trong cuộc trò chuyện dài có thể bị giật vị trí.
- Đóng tab cửa sổ dòng lệnh cuối cùng đã tạo ra một tab mới và nhấp nháy (#49).
- Đọc tệp không còn trả về nội dung cũ hoặc khai báo các dải dòng không thực sự được phân phối, ngay cả khi một tệp lớn được ghi đè tại chỗ với cùng kích thước (#54, cảm ơn @22nsuk).
- Lưu tệp và phục hồi hàng loạt duy trì mã hóa văn bản, từ chối lưu mất mát dữ liệu, bảo vệ bộ đệm đã sửa đổi khi có xung đột đọc và theo dõi ghi hàng loạt trong khi vẫn giữ quyền tệp và kiểu chữ đường dẫn (#39, cảm ơn @22nsuk).
- Trên macOS, `Cmd+Up` và `Cmd+Down` di chuyển con trỏ trong các trường văn bản thay vì kích hoạt phím tắt điều hướng không gian làm việc.
- Các tệp cấu hình và trạng thái bắt đầu bằng ký hiệu thứ tự byte (BOM) tải sạch sẽ thay vì bị lỗi hoặc khởi tạo lại.
- Đăng nhập bằng OpenAI giữ lại danh mục mô hình khả dụng đầy đủ thay vì vô tình ẩn các mô hình hợp lệ.
- Trên Linux, thao tác dán hoặc đọc hình ảnh từng làm sập dịch vụ nền của Mixdog và hủy lượt đang chạy; hình ảnh hiện được xử lý qua bản dựng thư viện hình ảnh hoạt động ổn định trên môi trường này (#56, #57, cảm ơn @cronoboris).
- Sau khi Mixdog bị tắt bất thường (tắt máy Windows, trình cài đặt, kết thúc từ Task Manager), ứng dụng có thể gặp lỗi trong mọi thao tác với thông báo "daemon session endpoint is unavailable" và không hiển thị cuộc trò chuyện cho đến khi tệp khóa còn sót lại được xóa; ứng dụng hiện tự nhận biết khóa cũ và tự phục hồi. Tệp không thể đọc trong thư mục tạm thời cũng không còn ngăn dịch vụ nền khởi động, và khi vẫn không thể khởi động, chi tiết lỗi sẽ hiển thị nguyên nhân thực tế cùng vị trí lưu nhật ký.

### Khác

- Đã xem xét bản dịch của các chuỗi mới và đã thay đổi trên tất cả 11 ngôn ngữ được hỗ trợ.
- Công bố kết quả đánh giá thô của Terminal-Bench cho DeepSeek V4.1 Flash trên 89 tác vụ so sánh Mixdog với DSH (#43), và bổ sung hồ sơ đánh giá đầy đủ cho GPT-6.1 Sol.
- Biểu tượng ứng dụng di động được cập nhật để phù hợp với dấu ấn titan trên máy tính để bàn (với bản cập nhật ứng dụng Android tiếp theo).

## v1.1.2 - 2026-10-12

Thông báo "Có gì mới" giờ xuất hiện sau khi cập nhật ngay cả khi bộ nhớ cục bộ của ứng dụng bị mất, chờ đến khi màn hình chào mừng hoặc phần giới thiệu ban đầu được đóng, và không xuất hiện lại sau khi hạ cấp.

Hướng dẫn khởi đầu không còn xuất hiện lại với người dùng hiện có sau khi mất bộ nhớ cục bộ hoặc cập nhật ứng dụng.

Mức dùng của Muse Code và MiMo giờ hiển thị ở hàng riêng trên thanh bên thay vì hiển thị như Grok.

Tốc độ Ultrafast được hiển thị màu cam trên nhãn mô hình, kể cả các hàng agent ở thanh dock bên.

Trong đảo trình soạn, nhấp vào phần tệp sẽ mở danh sách tệp đã thay đổi ở dock bên phải khi có nhiều tệp thay đổi (nếu chỉ một tệp thay đổi thì vẫn mở diff của tệp đó). Các phần agent và shell cũng mở danh sách của chúng ở dock bên, có định dạng giống thanh bên Agent và điều hướng được bằng bàn phím.

Các hàng công cụ không còn hiệu ứng ánh sáng quét qua khi đang chạy.

Thêm máy chủ MCP từ hộp thoại thêm giờ sẽ thực sự tạo máy chủ đó, và tên đã tồn tại sẽ bị từ chối thay vì ghi đè máy chủ hiện có.

Trên Linux, "Cho phép" cho quyền truy cập đầu vào của Computer Use giờ kiểm tra quyền truy cập thực tế vào `/dev/uinput`, sửa khi cần và giải thích cách xử lý nếu vẫn lỗi: đăng xuất rồi đăng nhập lại, thêm người dùng vào nhóm `input`, hoặc bật mô-đun uinput còn thiếu (#32).

## v1.1.1 - 2026-10-12

Tiếp tục phiên sau khi đổi mô hình ("Tiếp tục ở <mô hình>") và thử lại lượt bị lỗi ("Thử lại") không còn thất bại với lỗi "submit options contains an unsupported field."

Muse Code (Meta) hiện có sẵn dưới dạng nhà cung cấp theo gói đăng ký: đăng nhập bằng mã thiết bị trong trình duyệt và xem mức sử dụng theo chu kỳ và theo tuần ngay trong Mixdog.

Đăng nhập MiMo (Xiaomi) có sẵn tại Cài đặt → Tùy chọn nhà phát triển, cùng với Cursor và Antigravity (tắt theo mặc định).

Mục "Tệp hướng dẫn" mới trong Cài đặt → Chung có thể tự động đưa các quy tắc trong AGENTS.md / CLAUDE.md từ thư mục chính của bạn (~/.codex và ~/.claude) và thư mục dự án vào các phiên mới. Bạn có thể chọn AGENTS.md, CLAUDE.md, Tất cả hoặc Tắt. Mặc định là tắt; vì các tệp này được tin cậy như hướng dẫn, chỉ bật cho các kho lưu trữ mà bạn tin tưởng.

Daybreak Blue nay là công tắc theo từng tuyến trong "Suy luận tự động" trên các mô hình hỗ trợ, dựa trên danh sách mô hình của nhà cung cấp. Mô hình Blue riêng đã bị loại bỏ, và các tuyến hiện có chuyển sang một mô hình được hỗ trợ với Blue được bật.

- Bộ đánh giá suy luận tự động v6 được cài đặt tự động sau khi cập nhật. Đây là EmbeddingGemma 2 được tinh chỉnh riêng để đánh giá mức suy luận, và đánh giá cả yêu cầu lẫn các bước công cụ của agent. Trên cùng 12.029 mục giữ lại, nó chính xác hơn Jev 1.13 (đúng chính xác mức 78,5% so với 72,7%; lệch từ hai mức trở lên 0,6% so với 1,4%) và đưa ra quyết định trong khoảng 115 ms trên PC của bạn. Chi tiết: `docs/auto-reasoning-effort.md`

Suy luận tự động nay hiển thị là "Auto" ở mọi nơi có hiển thị mô hình và mức suy luận, gồm thanh bên agent, quy trình, lịch và webhook. Dòng trạng thái đang làm việc hiển thị mức suy luận mà Auto thực sự đã chọn, được dịch sang ngôn ngữ của bạn (ví dụ "Đang suy nghĩ (Trung bình)").

Thanh nổi phía trên ô nhập tin nhắn đã được thiết kế lại. Mục tiêu hiển thị biểu tượng trạng thái, chấm tiến độ theo từng tác vụ và "Đang xử lý"; agent, shell và tệp đã thay đổi được đếm riêng với biểu tượng riêng; và các agent đang chờ bạn phê duyệt hiển thị "Đang chờ phê duyệt" cùng số "Cần bạn xử lý" thay vì trông như đang bận. Nhấp vào một agent sẽ mở phiên của nó, thời gian chạy của agent nay tính từ lượt hiện tại thay vì từ lúc tạo, và thanh nổi vẫn hiện thêm một lúc sau khi hoàn tất công việc thay vì chớp tắt. Ngăn Agent cũng đánh dấu các agent đang chờ phê duyệt.

Tin nhắn của chính bạn không còn hiển thị "từ PC này"; thông tin thiết bị chỉ xuất hiện trên tin nhắn gửi từ thiết bị khác.

Cửa sổ Mức sử dụng mở ngay với các số liệu gần nhất trong khi số liệu mới nhất được làm mới ở chế độ nền.

Tự động cập nhật trên macOS nay đã hoạt động. Các bản phát hành trước thiếu nguồn cấp cập nhật cho macOS nên bản cài trên Mac không thể tự cập nhật.

Thông báo "có gì mới" sau khi cập nhật không còn bị mất nếu không hiển thị được; nó chỉ được đánh dấu là đã xem sau khi thực sự được hiển thị.

Trang cài đặt Kết nối không còn bị giật khi mở, và nút "Dùng" của "Tín dụng reset" trên điện thoại gọn hơn.

Đường dẫn công cụ dạng /C:/… nay được chấp nhận, edit chấp nhận old_str / new_str làm bí danh, nhiều đường dẫn nối trong một chuỗi được hiểu (trong dự án), và thông báo lỗi rõ ràng hơn.

Các lệnh shell chạy nền trong thời gian dài, chẳng hạn máy chủ phát triển, không còn chặn các lệnh shell mới.

Tệp tạm được dọn dẹp an toàn hơn, và tác vụ mới không còn bị báo là thất bại khi chỉ việc lưu tiêu đề tự động bị lỗi.

Mixdog Desktop nay chạy trên Linux dưới dạng AppImage hoặc gói .deb, cho x86_64 và arm64 (glibc 2.31 trở lên; Ubuntu 20.04, Debian 11 trở về sau) và tự động cập nhật. Trên GNOME với Wayland, Computer Use chụp ảnh màn hình qua tiện ích GNOME Shell của Mixdog đi kèm, hiển thị chỉ báo «đang sử dụng» trong shell mà không lấy tiêu điểm khỏi cửa sổ đang được điều khiển, và dừng bằng Ctrl+Alt+Esc; sau khi cài tiện ích lần đầu, hãy đăng xuất rồi đăng nhập lại một lần.

Mixdog cho Android 0.1.12 có cách ghép nối mới: trên PC, mở Cài đặt > Kết nối > Điện thoại, quét mã QR để cài ứng dụng, sau đó nhập mã 6 chữ số hiển thị ở đó vào ứng dụng và cho phép trên PC. Bản này cũng sửa lỗi ô nhập tin nhắn bị bàn phím che trên Android 15.

## v1.1.0 - 2026-10-11

- Tùy chọn Điện thoại mới trong Cài đặt > Kết nối hiển thị mã QR để cài đặt ứng dụng di động Mixdog (có sẵn cho iPhone qua bản beta TestFlight và cho Android dưới dạng tệp APK). Sau khi cài đặt, quá trình ghép nối hoàn tất bằng cách nhập mã gồm 6 chữ số vào ứng dụng và phê duyệt trên máy tính để bàn của bạn.

- Ứng dụng web hiện có thể nhận thông báo đẩy từ tất cả các máy tính đã ghép nối, giúp bạn nắm bắt kịp thời các tác vụ hoàn thành và phản hồi từ mô hình trên mọi thiết bị.

- Các tệp Markdown hiện cung cấp các chế độ xem Xem trước, Định dạng phong phú và Nguồn, cùng dàn ý và bản xem trước song song. Trình chỉnh sửa văn bản phong phú lưu các thay đổi trực tiếp vào tệp trong khi vẫn giữ nguyên frontmatter, dấu ngắt dòng và định dạng gốc, hỗ trợ phát hiện xung đột và sao lưu khi tệp bị thay đổi từ bên ngoài.

- Các dự án đã đăng ký trong thanh bên phiên hiện được sắp xếp thành các thư mục phía trên các phiên gần đây, hiển thị các cuộc trò chuyện mới nhất và nút để bắt đầu tác vụ mới trong dự án đó. Các danh mục và thư mục có thể được sắp xếp lại bằng cách kéo thả, và menu chuột phải cho phép mở, đổi tên, đánh dấu yêu thích, lưu trữ, xóa hoặc kế thừa phiên.

- Hỗ trợ ứng dụng máy tính để bàn đã quay trở lại cho máy Mac chạy bộ xử lý Intel (macOS x64) mà không cần phụ thuộc vào ONNX. Tính năng tìm kiếm từ vựng trong bộ nhớ được giữ lại, trong khi tìm kiếm ngữ nghĩa cục bộ và suy luận tự động được lược bỏ trên phần cứng Intel.

- Tính năng Lưu dưới dạng không còn ghi đè hoặc xóa tệp đích hiện có nếu quá trình tải xuống thất bại. Việc xóa thiết bị đã ghép nối khỏi Cài đặt > Kết nối sẽ tự động thử lại khi kết nối lại nếu máy chủ chuyển tiếp tạm thời không khả dụng.

- Thao tác đọc và chỉnh sửa tệp liên kết việc tái sử dụng bộ nhớ đệm và chỉ mục phạm vi với phiên bản tệp chính xác đã được xác minh. Việc xóa hoặc vá các tệp lớn trên 8 MiB trong apply_patch sẽ giới hạn mức sử dụng bộ nhớ thay vì đọc toàn bộ tệp, và quyền xem trước HTML cục bộ được giới hạn nghiêm ngặt trong phạm vi phiên gốc.

- Các giá trị cài đặt mặc định được lưu trong mã thay vì tệp trên đĩa: tệp cấu hình giờ đây chỉ lưu các tùy chỉnh của bạn, giúp các cài đặt chưa chỉnh sửa tự động áp dụng các giá trị mặc định mới sau khi nâng cấp.

- Mức tiêu thụ tài nguyên nền giảm đáng kể khi không hoạt động, với ít lượt kiểm tra daemon hơn, giảm tần suất theo dõi tệp khi tìm kiếm và lưu trữ bộ nhớ đệm tổng hợp hàng ngày cho thống kê sử dụng.

- Tổ hợp phím Shift+Enter luôn chèn dấu ngắt dòng ổn định trong ô nhập ngay cả sau khi nhập ký tự có phím Shift, và nhấn phím Enter không còn gửi tin nhắn sớm ngoài ý muốn khi đang gõ văn bản tiếng Hàn bằng bộ gõ IME.

- Đã rà soát và nâng cao chất lượng dịch thuật trên toàn bộ 11 ngôn ngữ được hỗ trợ, sửa các nhãn giao diện và cập nhật các hộp thoại được bản địa hóa.

## v1.0.12 - 2026-10-10

- Nhật ký thay đổi trong Cài đặt > Giới thiệu liệt kê ghi chú của phiên bản đã cài đặt; ở v1.0.11 nhật ký vẫn chỉ dừng ở v1.0.10, cả trên ứng dụng desktop lẫn trang web từ xa.

- Nhật ký thay đổi có sẵn bằng mọi ngôn ngữ của ứng dụng, và sau khi cập nhật, ứng dụng hiển thị một lần những điểm mới của phiên bản đó.

- Suy luận tự động được bật theo mặc định trên các mô hình được hỗ trợ: mỗi tin nhắn và mỗi bước công cụ nhận được mức suy luận phù hợp. Mô hình của tính năng này được tải xuống nền ở lần dùng đầu tiên thay vì lúc khởi động, và thẻ Tích hợp hiển thị mô hình cùng nền tảng mà nó dựa trên.

- Các liên kết tệp trong cuộc hội thoại mở cạnh cuộc hội thoại, trong bảng bên, dưới dạng tab. Một liên kết mới thay thế tab xem trước, nên các liên kết không còn chất đống thành nhiều tab; một tab được giữ lại khi bạn nhấp đúp vào nó, chọn Giữ mở hoặc chỉnh sửa tệp. Tối đa tám tab tệp được mở cùng lúc. Cài đặt > Chung > Xem trước liên kết sẽ tắt hành vi này.

- Các tệp CSV và TSV mở dưới dạng bảng có thể chỉnh sửa: sao chép và dán ô, thêm hoặc xóa hàng và cột, lưu bằng Ctrl+S, và hoàn tác hoặc làm lại bằng Ctrl+Z và Ctrl+Y.

- Các tệp PDF và Office (Word, PowerPoint, Excel) được xem trước trong bảng bên. Các trang Office mở lại tức thì, và một liên kết bắt đầu chuyển đổi tài liệu của nó ngay khi bạn trỏ vào.

- Có thể gắn sao cho các cuộc hội thoại: mục yêu thích nằm ở đầu danh sách phiên, và dấu sao xuất hiện khi bạn di chuột qua một hàng.

- Tìm kiếm tìm được văn bản trong các cuộc hội thoại trước đây. Một cuộc hội thoại đã xóa không để lại kết quả tìm kiếm nào, dù được xóa bằng cách nào.

- Cuộn lên trong lúc câu trả lời đang phát trực tiếp giữ nguyên vị trí của bạn thay vì nhảy ngược xuống cuối.

- Các hành động GitHub trong một câu trả lời được gom thành một thẻ GitHub, và vòng lặp của chỉ báo đang suy nghĩ không còn giật khi khởi động lại.

- Các tài khoản nhà cung cấp hiển thị email đăng nhập, và kết nối lại cùng một tài khoản sẽ giữ tên và lịch sử mức dùng của nó thay vì thêm một mục mới. Hộp thoại mức dùng không còn liệt kê các tài khoản đã bị ngắt kết nối.

- Một prompt được kéo từ hàng đợi về bản nháp không còn xuất hiện lại sau khi khởi động lại, và mở lại ứng dụng nhanh vẫn giữ cuộc hội thoại có thể chỉnh sửa thay vì mở ở chế độ chỉ đọc.

- Sửa lỗi bản dịch: các nhãn sai như Git trong tiếng Ý, Models trong tiếng Việt và Effort trong tiếng Trung và tiếng Nhật giờ hiển thị đúng.

- Trên giao diện web điện thoại, Enter chèn một dấu xuống dòng và nút gửi mới gửi tin.

- Memory khởi động được trên các hồ sơ Windows có tên thư mục người dùng không phải ASCII thuần.

- Các bản cập nhật bảo mật cho các phụ thuộc image-size và js-yaml (CVE-2025-71329, CVE-2026-84375).

## v1.0.11 - 2026-10-08

- Trình duyệt tích hợp hiển thị lại các trang trên màn hình Windows có tỷ lệ hiển thị trên 100%, thay vì lỗi "Browser display did not recover after the page changed" (#8). Các trang cũng theo dõi thay đổi tỷ lệ hiển thị, kể cả những tab không nằm trên màn hình vào lúc đó.

- Có thể đính kèm tệp Word, PowerPoint và Excel (.docx, .pptx, .xlsx, .xlsm) vào tin nhắn và tự động hóa, và văn bản của chúng đến được mọi mô hình. Các loại tệp không thể đính kèm giờ sẽ thông báo rõ và chèn đường dẫn tệp thay thế; tệp rỗng hoặc tệp không phải PDF thật bị từ chối kèm thông báo rõ ràng.

- PDF và hình ảnh từ trước đó trong cuộc hội thoại vẫn được gửi tới mô hình sau khi ứng dụng khởi động lại. Các mô hình không hỗ trợ PDF gốc nhận văn bản của PDF. Đọc PDF trên 100 trang sẽ trả về các trang đầu dưới dạng văn bản, còn PDF có mật khẩu hoặc không hợp lệ trả về lỗi rõ ràng thay vì làm hỏng các yêu cầu sau đó.

- Hình ảnh và tệp do công cụ MCP trả về đến được mô hình dưới dạng hình ảnh và tệp thay vì văn bản mã hóa thô; phương tiện không được hỗ trợ hoặc quá lớn sẽ được mô tả.

- Bản tóm tắt tạo khi thu gọn một cuộc hội thoại dài giờ bao gồm cả các tin nhắn dài và ghi chú các hình ảnh, tệp đính kèm.

- Các mô hình cục bộ chỉ hỗ trợ văn bản giữ lại văn bản của tài liệu đính kèm, còn hình ảnh trước đó trở thành một ghi chú ngắn thay vì làm dừng cuộc hội thoại.

- Có thể gửi phản hồi, kèm ảnh chụp màn hình tùy chọn, từ Cài đặt > Giới thiệu, và cũng có thể đọc nhật ký thay đổi tại đó.

- Các tin nhắn gần đây trong cuộc hội thoại có thể được tìm theo ý nghĩa trong truy hồi ghi nhớ ngay sau khi được lưu.

- Kết quả tìm kiếm chỉ được dùng lại khi còn mới (#7), và tìm kiếm danh sách tệp sau một tìm kiếm nội dung trả về tên tệp thay vì nội dung trước đó (#9).

## v1.0.10 - 2026-10-08

- Có thể đăng ký nhà cung cấp API tùy chỉnh trong Cài đặt với các bộ điều hợp kết nối riêng cho từng nhà cung cấp.

- Mã QR kết nối từ xa chỉ xuất hiện sau khi relay sẵn sàng, và các thẻ ghép nối cũ được xóa.

- Có thể chọn và lưu các bí danh mô hình tự động trỏ đến phiên bản mới của OpenRouter cho Main và các agent. Các bí danh mới nhất và mô hình ổn định không còn bị ẩn nhầm do tuổi danh mục, bản xem trước mới hơn hay giới hạn họ mô hình của bộ chọn mô hình.

- Khởi tạo bản vá gốc giữ cho tiến trình của nó tiếp tục chạy trong khi quá trình xác minh đang chờ, tránh thoát sớm khi khởi động trước và xác minh chồng lên nhau.

## v1.0.9 - 2026-10-07

- Hướng dẫn chung và hướng dẫn của dự án đến được mọi cuộc hội thoại mới ngay cả khi tiện ích mở rộng Ghi nhớ chưa được cài đặt hoặc đã bị tắt; công tắc đó giờ chỉ áp dụng cho các công cụ ghi nhớ và truy hồi. Lưu một hướng dẫn không còn phải chờ mô hình embedding vài giây, hướng dẫn được đưa vào đúng như đã viết mà không có id nội bộ, và tổng dung lượng có thể lên tới 32 KB.

- Đăng nhập GitHub từ Cài đặt, và mọi tính năng khác khởi chạy tiến trình terminal, hoạt động trở lại trong ứng dụng desktop đã cài đặt thay vì lỗi "posix_spawnp failed". Một tài khoản GitHub phụ cũ do gh lưu không còn khiến đăng nhập thành công bị báo "no account is signed in".

- Browser Use và Computer Use không còn yêu cầu phê duyệt trước lần gọi đầu tiên trong một phiên, và `setup set_first_use_approval` đã bị loại bỏ.

- Thẻ phê duyệt công cụ khớp với các thẻ xếp chồng phía trên ô nhập: biểu tượng cảnh báo, tiêu đề và công cụ nằm trên cùng một dòng, lý do nằm bên dưới chỉ kèm lệnh, đường dẫn hoặc URL cần phê duyệt (không có hàng thư mục hay danh sách đối số), và nút Từ chối nằm kín đáo bên cạnh nút Cho phép.

- Các mô hình mới nhận khả năng từ danh mục của nhà cung cấp thay vì chờ một bản phát hành: đổi mức suy luận giữa cuộc hội thoại trên định tuyến ChatGPT, chế độ nhanh và cài đặt cache trên định tuyến OpenAI API, chế độ nhanh trên Claude, và mức suy luận trên xAI. GPT-6.1 Sol và Claude Sonnet 5.5 hiện đã được hỗ trợ, và nút chuyển chế độ nhanh không còn xuất hiện trên các mô hình Claude không hỗ trợ.

- Claude Sonnet 5.5 hiển thị lại các ghi chú của nó giữa các lần gọi công cụ, và các mô hình Claude Fable và Mythos có thể dùng tìm kiếm web được lưu trữ.

- Phiên bản client mà mỗi nhà cung cấp mong đợi được ghi nhớ giữa các lần chạy, nên khởi động lại hoặc khởi động ngoại tuyến không còn quay về giá trị tích hợp cũ.

- Nhiều lỗi "conversation too long" hơn từ GLM, Kimi, Qwen, MiniMax, xAI và các backend khác giờ kích hoạt thu gọn thay vì kết thúc lượt, và tình trạng Claude quá tải giữa chừng khi đang trả lời tuân theo cùng quy tắc thử lại và dự phòng như khi xảy ra ở đầu câu trả lời.

- Thông báo và lỗi không còn xếp chồng phía trên ô nhập: xác nhận lệnh gạch chéo cùng các lỗi micro, tệp đính kèm và lệnh xuất hiện dưới dạng thông báo, còn tiến trình tải giọng nói chỉ hiển thị trên thẻ của nó trong Cài đặt. Mọi lỗi giờ đều hiển thị theo cùng một cách, không có thẻ viền, và các lần tải mô hình cục bộ hiển thị thanh tiến trình toàn chiều rộng dưới hàng của chúng.

## v1.0.8 - 2026-10-05

- Ứng dụng macOS được ký bằng chứng chỉ Developer ID và được Apple công chứng, nên bản tải xuống mở được mà không có cảnh báo Gatekeeper và tính năng tự động cập nhật của macOS có thể cài các phiên bản mới. Các lời nhắc về micro và AppleScript giờ giải thích Mixdog dùng chúng để làm gì.

## v1.0.7 - 2026-10-04

- Browser Use trên điện thoại phát trực tiếp trang trên desktop thay vì làm mới ảnh chụp, và nhận cùng các kiểu nhập chuột, chạm, cuộn, bàn phím và IME như ngăn trên desktop. Khi một agent bàn giao trang (ví dụ CAPTCHA), điện thoại cũng mở trang đó.

- Hoạt động của công cụ trong bản ghi hội thoại dễ quét hơn: mỗi hàng mở đầu bằng một động từ ngắn, thao tác đọc và tìm kiếm hiển thị kết quả theo từng tệp, danh sách hiển thị các hàng tệp, lệnh nằm trong hộp riêng, đầu ra `git diff` được hiển thị dưới dạng diff, và trang mà trình duyệt đã truy cập có một thẻ để mở lại trong ngăn.

- Thông báo lượt đã hoàn tất đến sớm hơn, hiển thị văn bản thuần thay vì Markdown thô, kết thúc ở một câu trọn vẹn, và không còn bị giữ lại bởi các tác vụ shell nền chạy lâu.

- Các phiên dùng gần đây mở nhanh hơn sau khi khởi động lại và khi mở lại.

- Công cụ setup có thể quản lý tài khoản OAuth, tùy chọn nhà phát triển, các ghim trên thanh hoạt động và máy chủ MCP của plugin, và các yêu cầu từ phiên chia ngăn được xử lý. Cửa sổ tự động xóa của chính nhà cung cấp giờ ghi đè cửa sổ toàn cục.

- Công cụ Git được bật ở bất cứ nơi nào đã cài `git`, mà không cần cài tiện ích mở rộng. Lịch và webhook luôn gửi tới phiên của ứng dụng.

- Giao diện ứng dụng giữ nguyên tỷ lệ 100%, các cài đặt được lưu ở cửa sổ hoặc terminal khác được áp dụng ngay, và đường viền, biểu tượng, khoảng cách danh sách cùng hiệu ứng xuất hiện của hộp thoại nhất quán hơn.

## v1.0.6 - 2026-10-03

- Thông báo đẩy trên điện thoại giữ im lặng khi ứng dụng đang hiển thị trên màn hình, theo dõi đăng ký mà trình duyệt tự gia hạn, và công tắc tự tắt khi thông báo bị chặn trong cài đặt hệ thống.

- Ứng dụng điện thoại không còn kẹt ở màn hình tải khi quay lại sau một lần cập nhật relay; nó tải xong ngay khi desktop kết nối lại, và lần khởi chạy đầu nhanh không còn bỏ qua việc cài service worker của ứng dụng.

- Trên Android, cử chỉ quay lại đóng bảng hoặc menu đang mở mà không làm thanh điều hướng nhấp nháy.

- Các tab không gian làm việc, tiêu đề bảng bên và nút dọn dẹp của Studio gọn hơn, và tab được chọn nổi bật rõ hơn.

- Nhãn mức dùng ngắn hơn, lượng hạn mức sắp đặt lại được tính theo giờ khi còn chưa đến một ngày và không bao giờ vượt quá phần còn lại, và các bản dịch được trau chuốt trên nhiều ngôn ngữ.

## v1.0.5 - 2026-10-03

- Ứng dụng desktop có thể hiển thị thông báo của hệ điều hành, kèm âm thanh, khi một lượt kết thúc với câu trả lời cuối cùng, và thông báo dẫn trở lại phiên đó.

- Các công cụ Office soạn tài liệu docx, xlsx và pdf từ HTML thông qua một phiên trình duyệt dùng chung.

- Mức dùng hiển thị ước tính giá trị hạn mức và tổng theo từng phiên.

- Các host Browser và Computer Use bền vững hơn: biến đổi khung, quyền riêng tư hình ảnh, ảnh chụp màn hình dạng lát và khôi phục sau lỗi.

- Kiểm tra cú pháp PowerShell không còn nhầm các đoạn động từ-gạch nối bên trong đường dẫn với cmdlet.

- `adm-zip` được cập nhật lên 0.6.1 do CVE-2026-102282.

## v1.0.4 - 2026-10-01

- Bộ chọn mô hình làm mới ngay khi nhà cung cấp thay đổi. Đăng nhập OAuth qua trình duyệt (OpenAI, Grok, Cursor, Antigravity) và chuyển tài khoản giờ tải lại bộ chọn ngay lập tức thay vì sau khi khởi động lại, và nhà cung cấp được kết nối, gỡ bỏ hoặc chuyển ở một cửa sổ cũng làm mới mọi cửa sổ desktop khác và điện thoại đã ghép nối.

- Đóng cửa sổ không còn hỏi phải làm gì. Cài đặt có lựa chọn "Khi đóng cửa sổ" giữa ẩn xuống khay (mặc định) và thoát hoàn toàn, biểu tượng khay có sẵn ngay từ lúc khởi chạy, và lời nhắc xác nhận thoát trong ứng dụng đã bị loại bỏ.

- Các hàng agent của quy trình hiển thị giống nhau ở mọi nơi: hàng không ghim mô hình, kể cả Tìm kiếm web, hiển thị "Mặc định", còn tên agent và nhãn mô hình không được dịch. Các tab không gian làm việc chưa chọn nằm trên một nền mờ thay vì các đường phân cách mảnh.

- Công cụ Goal và kỹ năng goal-management mô tả Mục tiêu là danh sách tác vụ cho công việc đã được phê duyệt, thực hiện xuyên suốt nhiều lượt, và loại trừ các lịch định kỳ và các mục tiêu phải chờ hàng tuần cho các sự kiện bên ngoài.

## v1.0.3 - 2026-10-01

- Việc tạo phương tiện ghi một hàng mức dùng cho mỗi tác vụ ảnh hoặc video với số token, ảnh, giây và chi phí mà nhà cung cấp báo cáo, nên phương tiện của Gemini, Antigravity, Codex và xAI xuất hiện trong tổng mức dùng và chi phí cùng với các mô hình văn bản. Giá phương tiện lấy từ danh mục giá đã công bố.

- Dừng và Tiếp tục của Computer Use khôi phục gọn gàng sau khi dọn dẹp thất bại: các worker rảnh được dừng thay vì hết thời gian chờ, và thao tác Dừng hoặc Tiếp tục của người dùng xóa trạng thái cũ "input not confirmed released".

- Các phiên đang chờ tác vụ shell nền hiển thị là đang chờ thay vì rảnh, và chỉ báo tác vụ shell không còn hiển thị tác vụ của chủ sở hữu trước hoặc mất các cập nhật đến trong lúc thăm dò. Danh sách phiên và agent bỏ qua các lần vẽ lại dư thừa khi không có gì thay đổi. Biểu đồ mức dùng, các trang trên thanh, tab không gian làm việc, danh sách tiện ích mở rộng và hộp thoại có giao diện được làm mới.

- Các lần quét grep và read đồng thời giống hệt nhau dùng chung một lần quét gốc, kết quả được lưu đệm bị vô hiệu theo từng đường dẫn sau khi chỉnh sửa, và một bản vá bị hủy sẽ dừng trước khi ghi thêm tệp. Tìm kiếm code graph khớp đường dẫn Windows bất kể chữ hoa chữ thường, dấu phân cách, tiền tố verbatim (`\\?\`) và UNC. Hook pre-tool bị lỗi giờ chặn công cụ thay vì để nó chạy.

- Kỹ năng browser giữ các trang ở chế độ nền trừ khi chính trang đó là sản phẩm bàn giao hoặc người dùng phải thao tác trên đó. Phát triển desktop (`npm run dev`) và các script E2E trực tiếp trên Windows chạy trong một hồ sơ cô lập mới trên cổng CDP `9342`.

## v1.0.2 - 2026-10-01

- Các nút sao chép trong bản ghi hội thoại có thể ghi vào clipboard từ cửa sổ desktop đáng tin cậy. Văn bản phản hồi, khối mã, đầu ra công cụ và diff theo từng tệp có phạm vi kiểm thử hồi quy cho văn bản được sao chép chính xác, các lần thử lại và nội dung thay đổi; việc đọc clipboard và quyền của các cửa sổ khác vẫn bị chặn.

- Các lệnh model và effort mở bộ chọn mô hình của cuộc hội thoại hiện tại, và các agent bị tắt giữ mô hình đã chọn cho chúng. Hướng dẫn khởi đầu giải thích khuyến nghị mô hình Maintainer, và chẩn đoán giờ bao gồm nhà cung cấp cục bộ, tính năng tích hợp, giọng nói và plugin bị thiếu hoặc không hợp lệ.

- Liên kết tệp trên Windows xử lý được dấu phân cách đã mã hóa và đường dẫn có khoảng trắng hoặc chữ Hàn. Một đề cập tệp lỗi ở lần tra cứu đầu có thể được nhấp để thử lại. Chọn tất cả của Studio bao gồm mọi mục trong tab, không chỉ các trang đã tải.

- Computer Use giữ các tham chiếu chụp khớp với các lần đọc lại khả năng truy cập, chỉ gắn lại an toàn các điều khiển được dựng lại khi danh tính quan sát được khớp, và chờ khi desktop nhập liệu bị khóa thay vì coi khóa là lỗi của bộ quan sát.

- Các tab không gian làm việc và hướng dẫn khởi đầu có kiểu dáng rõ ràng hơn, thanh bên phiên mở sẵn khi khởi động, và các nhóm công cụ không còn hiển thị huy hiệu lỗi tổng hợp. Văn bản hướng dẫn dự án không còn được thêm vào khối môi trường của system prompt. Các gói đã xuất bản loại trừ các bài kiểm thử phát triển lồng nhau.

## v1.0.1 - 2026-09-30

- Ứng dụng desktop trên Windows 11 giờ nằm trong khung cửa sổ Mica với lớp vỏ đơn sắc dịu hơn: cửa sổ bật lên và bảng được tách bằng bóng đổ thay vì đường viền, vùng chọn không còn chuyển sang màu xanh, và màu nhấn được dành cho trạng thái đang hoạt động. Văn bản theo một thang cỡ chữ duy nhất (chú thích 12px đến tiêu đề trang 20px và các số liệu nổi bật), tab được chọn là một thẻ nổi, các nút phá hủy giữ trung tính cho đến khi di chuột qua, và các biểu đồ mức dùng và ngữ cảnh dùng chung một bảng màu.

- Đóng cửa sổ sẽ hỏi một lần là giữ Mixdog chạy trong khay hay thoát hoàn toàn, và ghi nhớ câu trả lời. Thoát trong khi một agent vẫn đang làm việc sẽ hỏi mỗi lần.

- Mức dùng gói đăng ký hiển thị tỷ lệ của từng mô hình dưới dạng vùng xếp chồng bên dưới đường tổng, và thẻ khi di chuột của nó chỉ đi theo con trỏ bên trong biểu đồ.

- Cuộc hội thoại luôn bám vào tin nhắn mới nhất khi một thẻ đổi chiều cao trong lúc cuộn. Các tệp SVG mà agent viết xuất hiện dưới dạng kết quả hình ảnh và mở trong trình xem của hệ thống, và các agent bàn giao công việc trực quan như SVG hoặc trang HTML dưới dạng tệp đã lưu thay vì dán mã nguồn của chúng.

## v1.0.0 - 2026-09-30

- Ghi nhớ không còn bị hỏng do việc dựng lại runtime. Runtime ghi nhớ được dựng lại sẽ được xuất bản dưới một thẻ phát hành mới thay vì thay thế các tệp mà ứng dụng đã cài đặt xác minh, runtime mới được cài bên cạnh runtime đang dùng thay vì xóa nó trong khi PostgreSQL vẫn chạy từ đó, và hai tiến trình cài đặt cùng lúc không còn xóa bản tải xuống của nhau. Các bản triển khai phát triển cục bộ từ chối chạy từ một nhánh nằm sau nhánh upstream của nó.

- Thẻ công cụ không còn đánh dấu các lệnh gọi đã xong là thất bại. Một lệnh có đầu ra chứa dòng `status:`, một `git diff --quiet` hoặc `git grep` báo có khác biệt hoặc không khớp, một tra cứu code_graph không tìm thấy ký hiệu, và việc phân trang các kết quả tidy đã lưu giờ hiển thị là đã hoàn tất; một lệnh git thoát với mã khác 0 hiển thị là thoát, giống shell; và một lệnh browser hoặc computer bị dừng vì người dùng giành quyền điều khiển hiển thị là đã hủy.

- Ít lệnh gọi công cụ thất bại hơn do sai sót đối số ở lần thử đầu: công cụ git thêm `git` đứng đầu còn thiếu, read khai báo giới hạn 10 mục tiêu trong schema của nó, và một Goal đầy các tác vụ đã hoàn thành cho biết cách dành chỗ cho tác vụ mới. Nhật ký lỗi giờ ghi lại các mục tiêu read và kích thước đầy đủ của các lô đường dẫn.

- Các yêu cầu được tính giá theo bậc mà chúng thực sự được gửi: yêu cầu Fast và Priority dùng giá đã công bố, yêu cầu Fast được thử lại ở chế độ tiêu chuẩn được tính như tiêu chuẩn, và các biến thể Fast của Cursor được tính như mô hình trong danh mục của chúng. Bật tắt Fast cập nhật dòng trạng thái ngay lập tức.

- Các quy tắc xác thực dữ liệu của Excel được kiểm tra trước khi tạo sổ làm việc, nên loại quy tắc không xác định hoặc thiếu giới hạn sẽ thất bại ngay từ đầu trên cả hai backend. Vệt sáng hoạt động trực tiếp là một dải ngắn hơn, nhạt hơn, và tên tóm tắt công cụ dùng độ đậm vừa.

## v0.9.175 - 2026-09-29

- Các agent Claude giờ giữ cache hội thoại trong 5 phút thay vì một giờ. Khi yêu cầu tiếp theo của agent đến sau khi cache đó hết hạn — sau một lần build hoặc kiểm thử dài, hoặc khi một agent đã xong được tiếp tục — nó thu gọn cuộc hội thoại trước, để yêu cầu ghi lại cuộc hội thoại đã thu gọn thay vì mọi thứ agent đã tích lũy. Trong một lần phát lại mức dùng agent Claude gần đây, điều này giảm chi phí token của agent khoảng một phần tư. Các phiên Lead không thay đổi.

- Nhiều phiên chạy song song không còn làm chậm nhau. Tin nhắn đang chờ được giữ theo từng phiên, tóm tắt phiên và mức dùng gateway được nối thêm thay vì ghi lại, bản ghi hội thoại đã lưu được phân tích ngoài vòng lặp chính, và một chu kỳ ghi nhớ bị lỗi sẽ giãn cách thay vì thử lại dồn dập. Khi daemon thoát, nó ghi lại lý do. Máy chủ phiên đa tiến trình riêng biệt đã bị loại bỏ; các phiên chạy ngay trong daemon.

- Mức dùng gói đăng ký được ghi trước khi chuyển tài khoản giờ được tính cho tài khoản đang dùng khi bắt đầu ghi. Grok, Claude và Cursor báo phiên bản client hiện tại của chúng thay vì giá trị cố định.

- Ứng dụng desktop không còn hiển thị một phiên trống khi daemon gửi nội dung ngay sau khi trả lời yêu cầu mở. Script khởi động của ứng dụng đóng gói được chính sách bảo mật nội dung cho phép, và việc kiểm tra gốc dự án, lỗi điều phối relay và khôi phục phiên trình duyệt đã được sửa.

- Sổ làm việc và tài liệu được chỉnh sửa không cần Office: xóa một ô trống không còn xóa ô đứng sau nó, xóa một bình luận tìm được các bình luận có định dạng tác giả, các phần liên kết bằng đường dẫn tuyệt đối được phân giải, và văn bản trông giống mẫu thay thế được chèn nguyên văn.

- Các runtime tải xuống (PostgreSQL, pgvector, phông chữ, FFmpeg) được kiểm tra theo checksum đã ghim trước khi dùng. Các công cụ gốc sửa lỗi phân tích window-id có thể cắt đôi một ký tự nhiều byte, một phép tính thời gian có thể tràn số, và việc thay thế snapshot có thể để lại tệp dở dang.

## v0.9.174 - 2026-09-29

- Hộp thoại mức dùng giờ trả lời thêm một câu hỏi: hạn mức của gói đăng ký đã được dùng hết như thế nào. Bên cạnh mức dùng token, một tab Mức dùng gói đăng ký theo dõi các cửa sổ giới hạn riêng của từng nhà cung cấp — Codex, Claude, Grok, Cursor, Antigravity và OpenCode Go — khi chúng tăng và đặt lại, cùng với các mô hình làm đồng hồ nhích lên và lịch sử các cửa sổ trước đó. Mixdog ghi lại mọi số đọc hạn mức mà nó đo được; mức tăng không có yêu cầu Mixdog nào đứng sau được hiển thị là mức dùng từ bên ngoài Mixdog, chẳng hạn ứng dụng web của nhà cung cấp. Đồng hồ nhà cung cấp trong bảng mức dùng mở thẳng gói đăng ký của chính nó.

- `/doctor` cũng hoạt động trong ứng dụng desktop, dưới dạng hộp thoại (cũng có tại Cài đặt → Hệ thống → Doctor). Nó chạy cùng các kiểm tra sức khỏe chỉ đọc như TUI, tất cả cùng lúc với thời hạn cho mỗi kiểm tra để một kiểm tra bị treo không thể che các kiểm tra khác, và mọi cảnh báo hay lỗi đều nêu cách khắc phục.

- Các bản trình bày PowerPoint mới được thiết kế bằng HTML. Mô hình bố cục từng slide bằng HTML và CSS, Chrome hoặc Edge cục bộ kết xuất nó, và `author` biến những gì trình duyệt đã vẽ thành các đối tượng PowerPoint gốc, có thể chỉnh sửa: hộp văn bản giữ nguyên ngắt dòng của trình duyệt, hình dạng, đường kẻ, bảng, biểu đồ và hình ảnh. Văn bản tiếng Hàn ngắt đúng chỗ người đọc mong đợi, một bước kiểm tra hình học từ chối các slide có căn chỉnh đã khai báo mà trình duyệt không thể xác nhận, và `render` hiển thị từng trang HTML cạnh bản kết xuất PowerPoint của nó. Lộ trình script vẫn được giữ cho các bản trình bày muốn dùng các thiết bị đã đo của bộ công cụ, hoặc khi không có trình duyệt cục bộ.

- Chèn hoặc xóa hàng và cột trong sổ làm việc không cần Excel giờ ghi lại mọi thứ có nhắc đến các ô đó, giống như Excel: công thức trên mọi trang tính, tên đã định nghĩa và vùng in, định dạng có điều kiện, xác thực dữ liệu, chuỗi dữ liệu biểu đồ, nguồn pivot, bộ lọc, liên kết, ô hợp nhất, bảng và hình vẽ. Trước đây các ô bị di chuyển trong khi tham chiếu vẫn giữ nguyên, nên tổng của báo cáo vẫn cộng vùng cũ và hiển thị 72,200 trong khi Excel hiển thị 74,700. Một chỉnh sửa có tham chiếu không thể ghi lại sẽ bị từ chối, kèm danh sách, trước khi có bất kỳ thay đổi nào.

- PDF và các dải bảng tính được dàn trang giữ ngày, giờ, phân số và số tiền kiểu Hàn trên một dòng. "10월 14일", "14시 30분", "3분의 1", "12만 6천 원" và "24억 원" không còn bị ngắt giữa chừng, điều từng làm ngày quyết định hay khoản tiết kiệm bị tách sang hai dòng.

- Các tệp Office cho ra kết quả giống nhau dù do Microsoft Office hay trình ghi di động tích hợp tạo ra. Một lần so sánh song song dài của cả hai đã căn chỉnh khoảng cách Word, chế độ tương thích và bảng; Excel autofit, thụt lề, đường viền, thiết lập in và biểu đồ dựng sẵn; PowerPoint ngắt dòng tiếng Hàn, phông chữ Đông Á, chân trang, cắt ảnh bìa, bóng đổ và độ trong suốt; và căn chỉnh PDF cùng độ rộng bảng. Các kiểm tra rà soát báo cáo cùng các vấn đề trên cả hai backend, biểu đồ Excel có thể đọc vùng của trang tính khác, và `set_chart_data` giữ liên kết và tên chuỗi của biểu đồ.

- Computer Use chạy trên macOS và Linux. Các bản dựng desktop cho các hệ thống đó đi kèm một backend gốc nói cùng giao thức với host Windows và áp dụng cùng danh sách hành động và giới hạn. Một chuỗi giờ cũng có thể tác động lên nhiều phần tử của một lần quan sát: mỗi bước sau chứng minh lại phần tử của nó với cây khả năng truy cập đang chạy, và chuỗi dừng khi chuyển cửa sổ, khi có lỗi, hoặc khi gặp phần tử bị vô hiệu hóa hay nằm ngoài màn hình.

- Ứng dụng điện thoại mở và kết nối lại nhanh hơn và truyền ít dữ liệu hơn nhiều. Bản ghi hội thoại hiển thị ngay sau lần đồng bộ đầu tiên, các lần kết nối lại ngắn tiếp tục bằng delta thay vì đồng bộ lại toàn bộ, điện thoại chỉ phản chiếu tab mà nó đang hiển thị, bản xem lại lượt đã thu gọn đọc tên tệp và số lượng mà không cần văn bản bản vá, và các tìm kiếm dự án chậm không còn giữ chân các lệnh gọi khác. Ứng dụng điện thoại được mở sẵn sẽ kiểm tra bản triển khai mới khi quay lại nền trước, và áp dụng một bản ngay cả khi đang ngoài màn hình hoặc giữa lượt.

- Daemon dùng ít bộ nhớ hơn và ít bị treo hơn: các phiên chỉ lưu những gì đã thay đổi, sổ cái mức dùng chạy ngoài luồng chính, khóa tệp và các lệnh gọi git không còn chặn nó, và bản ghi hội thoại dài được nạp theo từng bước 1 MB. Desktop và điện thoại kết xuất Markdown đang phát và cuộn cảm ứng với ít lần bố cục hơn, và bản ghi hội thoại của ứng dụng web không còn giật khi các hàng đang được đo.

- Nhập bằng giọng nói cho biết nó đang chuẩn bị cho đến khi việc thu thực sự bắt đầu, khởi động sẵn việc phiên âm trong khi bạn nói, và phiên âm nhanh hơn mà không chặn ứng dụng.

- Kết quả công cụ tốn ít token của mô hình hơn. `read` trả về các hàng mà không có số dòng — TUI và desktop vẫn vẽ phần lề — giúp giảm khoảng 16% token trên các phiên đã ghi; thông báo shell và tác vụ ngắn hơn; và các chỉnh sửa báo đường dẫn tương đối so với thư mục làm việc.

- Thu gọn mang theo ít tài liệu cũ hơn trong các cửa sổ ngữ cảnh lớn. Phần hội thoại nguyên văn và lịch sử công cụ gần đây được giữ lại qua một lần Thu gọn bị giới hạn ở 20,000 token thay vì tăng theo cửa sổ. Ảnh chụp trình duyệt hoặc quan sát desktop bị một lần sau của cùng trang hay cửa sổ thay thế chỉ giữ kết quả và một con trỏ tới bản gốc đã lưu trữ, và các câu trả lời cũ hơn bỏ phần phát lại mờ đục của nhà cung cấp trong khi vẫn giữ các lệnh gọi và kết quả công cụ.

- Một nhà cung cấp tạm thời không khả dụng không còn kết thúc lượt ngay khi các lần thử lại của chính nó hết. Khi chưa có gì xuất hiện trên màn hình, lượt chờ thêm vài chu kỳ khôi phục, từ 15 giây đến một phút, và tuân theo Retry-After của chính máy chủ. Khi luồng bị cắt trong lúc đối số của một lệnh gọi công cụ vẫn đang đến, lệnh gọi đó không được chạy, và mô hình được bảo hãy chia nội dung thành các lệnh gọi nhỏ hơn thay vì gửi lại toàn bộ.

- OAuth của Cursor và Antigravity (Gemini) là các công tắc riêng trong Cài đặt → Nhà phát triển, và mỗi cái chỉ bật sau khi bạn xác nhận rủi ro bị hạn chế tài khoản khi dùng nhà cung cấp đó qua OAuth. Biến môi trường `MIXDOG_DEV_PROVIDERS` không còn bật chúng.

- Cuộc hội thoại không còn nhảy khi các thanh phía trên ô soạn thảo mở hoặc đóng: chúng trượt qua chuyển động thay vì dịch bản ghi hội thoại toàn bộ chiều cao của chúng cùng lúc, và mở một phiên không còn nháy lên số lượng xem lại lượt rồi biến mất ngay sau đó.

- Đổi tên tệp hoặc thư mục trong trình khám phá giữ các tab trình soạn thảo đang mở trên đường dẫn mới. Tệp có chỉnh sửa chưa lưu bị từ chối cho đến khi được lưu, vì bộ đệm của nó thuộc về đường dẫn cũ.

- Studio dọn dẹp hàng loạt: các mục đã chọn, mọi thứ trước một ngày, các mục có tệp đã mất, hoặc toàn bộ một loại. Cài đặt → Giới thiệu liệt kê một địa chỉ hỗ trợ kèm nút Sao chép và Email, và hộp thoại Clear browsing data của trình duyệt tích hợp đã bị loại bỏ.

- Một lượt mục tiêu tự động không gọi công cụ nào giờ sẽ chờ thay vì nhắc lại.

## v0.9.173 - 2026-09-22

- Tin nhắn trong hàng đợi được khôi phục giữ văn bản mà daemon đã xác nhận. Khôi phục một tin nhắn sẽ công bố hai lần trong cùng một nhịp — phỏng đoán cục bộ trước, câu trả lời của daemon một lát sau — và cả hai đều được đóng dấu bằng đồng hồ. Khi chúng rơi vào cùng một mili giây, ô nhắc coi cái thứ hai là cái thứ nhất và giữ phỏng đoán, nên một tin nhắn đã chỉnh sửa có thể quay lại sai lệch tinh vi. Ô nhắc giờ theo chính văn bản, không chỉ theo dấu thời gian.

- Nhảy hai lần trong cùng một khoảnh khắc không còn làm mất lần nhảy thứ hai. Hai yêu cầu "đi tới dòng này" trong cùng một mili giây mang cùng một dấu thời gian, và trình soạn thảo chỉ đọc dấu thời gian, nên yêu cầu thứ hai bị bỏ và con trỏ nằm ở dòng đầu.

- Một tìm kiếm bị sập không còn kéo sập cả công cụ tìm kiếm. Công cụ vốn đã biết cách trả lời một yêu cầu lỗi bằng một lỗi và tiếp tục phục vụ, nhưng bản dựng phát hành được biên dịch sao cho bất kỳ sự cố nào cũng giết tiến trình — làm mất mọi tìm kiếm khác đang chạy và chỉ mục tệp đã khởi động. Giờ nó vẫn sống sót, trả lời yêu cầu đó bằng một lỗi, và giữ các cache của mình. Nếu sự cố xảy ra khi đang thu thập tệp, các đường dẫn đã thu thập vẫn được công bố thay vì lặng lẽ biến mất khỏi câu trả lời.

- Áp dụng và Xóa trên một hàng nhà cung cấp cục bộ nằm trên cùng một dòng. Chúng lệch nhau hai pixel vì hàng trộn một ô nhập cao hơn với một nút thấp hơn.

- Dọn dẹp mã cho bạn biết khi một công cụ không phải là công cụ bạn nghĩ. Nếu một formatter hoặc linter cùng tên có thể truy cập trên máy bạn nhưng không phải cái Mixdog chạy, báo cáo giờ nêu tên cả hai, kèm phiên bản — chạy tệp nhị phân khác đó không nói lên điều gì về kết quả bạn được hiển thị. Một lần dọn dẹp cũng tách các phát hiện trong những tệp bạn đã chạm vào khỏi các phát hiện trong những tệp chưa bị động tới trong kho, nên áp dụng các bản sửa cho cả thư mục không còn ghi lại các tệp bạn không định thay đổi.

- Cập nhật ứng dụng đã cài không còn dừng lại vì phần mềm diệt virus đã xóa một tệp mà bản cập nhật vốn sẽ bỏ. Việc chuẩn bị giải nén toàn bộ ứng dụng đã cài và xóa phần sắp được thay thế; một tài sản renderer bị cách ly là đủ để hủy bản triển khai.

## v0.9.172 - 2026-09-21

- Một trang không còn mở ra bằng cách thông báo những lượt tải xuống mà nó chưa từng thực hiện. Các tệp đã lưu thuộc về phiên, nhưng mỗi trang theo dõi những gì nó đã báo cáo từ con số không, nên mọi trang mở sau đó đều chào người gọi bằng toàn bộ phần tồn đọng — một trang tìm kiếm báo cáo một tệp mà tab khác đã lưu vài phút trước. Một trang mới bắt đầu với hiểu biết về những gì đã xảy ra trước khi nó tồn tại; một tệp được lưu trong khi nó đang mở vẫn đến được với nó.

- Lỗi của chính trình duyệt không còn bị hiểu là lỗi của trang. Một lệnh gọi CDP hết thời gian, một khung con không thể gắn vào, một lần chặn bắt không thể trả lời — tất cả đều bị ghi thành lỗi console của trang, nên phản hồi về một trang web bình thường có thể mở đầu bằng `CDP Runtime.evaluate timed out` như thể trang đã ghi nó. Chúng vẫn đọc được qua `console`, được đánh dấu `[browser]`, và không còn được tính vào các lỗi mà trang phải chịu trách nhiệm.

- Hạn chót bị chạm khi đang có hộp thoại mở sẽ nói rõ điều đó. Một alert, confirm hoặc prompt làm treo luồng chính của trang, nên lệnh gọi tiếp theo chết vì hết thời gian mà chỉ có hạn chót — và lần thử lại hiển nhiên cũng hết thời gian y như vậy. Lỗi giờ nêu tên hộp thoại và nội dung của nó, và nói hãy trả lời nó bằng `handle_dialog` trước khi tác động lên trang trở lại.

- Việc đổi route phía client được trả lời bằng màn hình mà nó tạo ra, không phải màn hình mà người gọi đã rời đi. Các ứng dụng một trang đổi địa chỉ bằng `history.pushState` và kết xuất giao diện mới một lát sau; không có tài liệu nào được tải, nên bước chờ ổn định thấy một trang yên tĩnh và trả về ngay — và một `expect.url` được thỏa mãn bởi địa chỉ mới trước khi có gì được vẽ. Nhấp "Learn" trên react.dev trả lời bằng trang chủ dưới địa chỉ `/learn`. Khi một hành động đổi địa chỉ mà không tải, phản hồi giờ chờ trang yên tĩnh trở lại và điều kiện URL không được cắt ngang việc đó. Đo trên bộ kiểm thử thiết bị thật: độ trễ của navigate, click và snapshot không đổi, vì chỉ các lần đổi route trong cùng tài liệu mới phải chờ thêm.

- Chi tiết WebSocket hiển thị yêu cầu nâng cấp mà nó thực sự đã gửi. Trước đây chỉ ghi địa chỉ và phản hồi bắt tay, nên `network` trả lời bằng phần header yêu cầu trống — mà một lần nâng cấp bị từ chối thường được giải thích bởi `Origin`, `Sec-WebSocket-Protocol` hoặc một cookie. Thông tin xác thực vẫn bị che.

- Một cú nhấp mở ra một tab không còn bị báo là cú nhấp không làm gì. Một liên kết `target="_blank"` để nguyên tài liệu hiện tại, nên phản hồi trả lời "No observable change" và bảo người gọi tìm phần tử che phủ — trong khi trang vừa mở nằm trong `list_tabs` mà không được nhắc tới. Phản hồi giờ nêu tên trang đã mở và cách thao tác trên nó.

- `drag` nhận các mục tiêu không cần snapshot như mọi thao tác con trỏ khác. Hai đầu của nó trước đây chỉ nhận ref hoặc tọa độ thô, mà các phần tử trang cho phép kéo — thẻ, hàng danh sách, vùng thả — thường không có tên truy cập được và do đó không có ref, nên di chuyển một cái phải dựa trên snapshot trực quan ngay cả khi đã biết bộ chọn CSS. `target` và `dropTarget` giờ gọi tên hai đầu, được phân giải cùng nhau trong một lần quan sát; ref và tọa độ hoạt động như trước, và cả hai đầu vẫn phải được chỉ định theo cùng một cách.

- Một tệp đã lưu không còn bị thông báo là một yêu cầu thất bại. Một địa chỉ chuyển thành lượt tải xuống sẽ hủy chính lần điều hướng của nó, và Chromium báo việc hủy đó là `net::ERR_ABORTED`, nên phản hồi liệt kê lượt tải xuống cũng liệt kê nó như một lỗi mạng gần đây. Các yêu cầu bị hủy — lượt tải xuống, fetch mà trang bỏ dở, điều hướng bị thay bằng cái khác — vẫn đọc được qua `network` nhưng không còn được tự nêu như lỗi của trang; một yêu cầu thực sự thất bại vẫn được nêu.

- Phản hồi `brief` không còn biến một trường đã điền thành thay đổi toàn trang. Nó so sánh với lần quan sát trước của người gọi, và khi lần quan sát đó bị giới hạn hoặc lọc thì nó chưa từng báo phần còn lại của trang — nên mọi phần tử nằm ngoài đều bị liệt kê là "changed or new". Điền ba ô trong một biểu mẫu trả lời bằng mười lăm phần tử, và gõ một từ tìm kiếm trả lời bằng một trăm bốn mươi sáu. Phản hồi giờ tách những gì hành động đã thay đổi một cách chứng minh được khỏi những gì lần quan sát trước đơn giản là chưa bao phủ, và nói lần quan sát đó chứa bao nhiêu phần của trang. Cả hai cách đều không bỏ sót gì.

- Header yêu cầu trong `network` là những header thực sự đã được gửi. Chromium báo một tập tạm thời trước rồi thêm ngôn ngữ, mã hóa, client hint và cookie sau đó, nên chi tiết yêu cầu có thể chỉ hiển thị hai header và trông như thể trang chưa từng yêu cầu nội dung tiếng Hàn. Tập sau được gộp vào; thông tin xác thực vẫn được nêu tên và không bao giờ hiển thị. Tên header không phân biệt chữ hoa chữ thường và hai báo cáo viết chúng khác nhau, nên việc gộp giữ một mục cho mỗi header — cách viết và giá trị đã đi qua đường truyền — thay vì liệt kê `User-Agent` và `user-agent` như thể yêu cầu mang cả hai.

- Các trang web thấy Browser Use là bản dựng Chrome đang kết xuất chúng. Chuỗi agent vẫn mang phiên bản ứng dụng desktop và runtime Electron, trong khi client hint mà cùng các trang đó nhận chỉ nêu Chromium; GitHub đáp lại mâu thuẫn đó bằng một bức tường đăng nhập trên một kho công khai. Phân vùng trình duyệt giờ trình bày chuỗi Chrome thuần — bớt một dấu vân tay, và ít đường vòng "unsupported browser" hơn — và user agent giả lập vẫn được ưu tiên khi một tác vụ yêu cầu.

- Các trang liên tục gắn khung lại có thể được quan sát. Các cổng thông tin và trang nhất báo mở các ô quảng cáo và widget theo từng đợt, và một snapshot bắt đầu giữa đợt từng bỏ cuộc với "frame topology changed during observation" — lặp lại được, ở lần thử thứ nhất và thứ hai. Quan sát không có tác dụng phụ, nên bộ thu thập giờ chờ một lát cho đợt đó lắng xuống và đọc lại, tới một ngưỡng nhỏ, thay vì đưa người gọi một lỗi cho một trang chỉ đang bận. Khi việc đọc vẫn thất bại, phản hồi giờ nói trang đã tải và chỉ việc đọc nó thất bại, nên bước tiếp theo là quan sát lại thay vì bỏ một trang vẫn ổn.

- Một trang chỉ báo cáo lỗi của chính nó. Các yêu cầu và lỗi console từ tài liệu trước vẫn nằm trong sổ ghi, nên snapshot của một trang bình thường có thể liệt kê các yêu cầu bị hủy từ trang web đã truy cập trước đó, và `console` trên một trang sạch có thể trả lời bằng lỗi của trang trước — cả hai đều đưa người đọc đi tìm một lỗi không tồn tại. Tải một tài liệu mới sẽ xóa chúng; điều hướng trong cùng tài liệu giữ lại, vì không có gì được tải lại.

- Các race hiển thị của Browser Use không còn là lỗi. Một lần chụp thua một lần điều hướng hoặc đổi kích thước cửa sổ giờ trả lời bằng dấu hiệu lấy mẫu lại thay vì một lỗi, vì ngăn luôn sẽ yêu cầu lại bất cứ thứ gì trang hiển thị tiếp theo. Duyệt web bình thường từng làm đầy nhật ký ứng dụng bằng các lỗi chụp — mười bảy lỗi trong một lần chạy bộ kiểm thử, giờ là không — và điện thoại đã ghép nối báo cùng race đó là "could not connect to browser screen"; giờ nó lấy mẫu lại theo nhịp đang hoạt động và chỉ báo cáo khi màn hình thực sự ngừng tiến triển.

- Xóa dữ liệu duyệt web của Browser Use. Ngăn trình duyệt có một nút cục tẩy xóa cache, dữ liệu mà các trang lưu trên thiết bị này và cookie, mỗi thứ là một quyết định riêng: cache được chọn sẵn vì mất nó chỉ tốn một lần tải lại chậm hơn, còn cookie khiến bạn bị đăng xuất khỏi mọi trang và không bao giờ là mặc định. Mỗi phạm vi được xóa riêng, nên một lỗi được báo là lỗi thay vì biến mất sau các phạm vi đã thành công. Xóa cookie cũng ghi lại tệp được niêm phong mang các phiên đăng nhập qua các lần khởi động lại, nên một lần đăng nhập bạn đã xóa không quay lại vào lần mở ứng dụng tiếp theo — và nếu không thể ghi lại tệp đó, cookie được báo là chưa xóa thay vì đã xong. Trước đây phân vùng dùng chung phình to trên đĩa mà không có cách thu hồi.

- Các chỉ số `performance` của Browser Use báo bộ nhớ của tiến trình vẽ trang, không chỉ heap JavaScript: một trang có hình ảnh và lớp chiếm nhiều bộ nhớ từng trông nhỏ. Kết quả đọc nêu tên tiến trình, vì một renderer có thể vẽ nhiều trang của cùng một trang web.

- Chính sách miền của Browser Use bao gồm cả kết nối ngang hàng. Khi người vận hành hạn chế các miền mà một trang được truy cập, WebRTC không còn vượt qua bộ lọc qua STUN và TURN: kết nối ngang hàng bị từ chối trong trang và trong mọi khung con. Khi không có chính sách miền thì không có gì thay đổi, và đây vẫn là sự kiềm chế đối với mã của trang chứ không phải ranh giới mạng.

- Ảnh chụp màn hình phần tử của Browser Use. `snapshot mode=visual` nhận `ref` hoặc `target` và trả về phần tử đó thành một hình ảnh riêng. Hộp được đo bằng pixel CSS của tài liệu trên cùng — các khung cùng tiến trình gộp độ lệch của chúng ở phía trang, một khung khác nguồn cộng độ lệch phiên của nó mà không có hit test bảo vệ đầu vào, vì một bức ảnh không gửi gì và một khung dưới phép biến đổi CSS vẫn xứng đáng có một bức — và vùng cắt được co giãn theo tỷ lệ ảnh trên viewport, nên đúng trên màn hình phóng to hoặc DPI cao. Một phần tử cao hoặc rộng hơn cửa sổ được cắt ra từ ảnh chụp tài liệu thay vì viewport, nên một bảng hay bài viết dài đến nguyên vẹn thay vì dừng ở mép màn hình; chỉ một trang quá lớn để chụp mới quay về phần nhìn thấy, và nói rõ điều đó. Hình ảnh chỉ dùng để kiểm tra: nó không bao giờ được gắn làm căn cứ tọa độ, vì ref vẫn là cách để tác động lên phần tử. `mode=semantic`, `fullPage` và `format=pdf` từ chối một target thay vì bỏ qua nó.

- Độ trung thực đầu vào của Browser Use. `drag` giờ hoàn tất thao tác kéo HTML5 của chính trang: cơ chế chặn kéo của Chromium trao dữ liệu mà trang đã bắt đầu và cử chỉ kết thúc bằng `dragEnter`/`dragOver`/`drop`, thứ mà thẻ kanban, danh sách sắp xếp được hay vùng thả tệp thực sự lắng nghe; các trang chỉ theo dõi sự kiện chuột giữ đường dẫn cũ. `type` gửi một sự kiện phím thật cho mỗi ký tự thay vì chèn cả chuỗi, nên tự động hoàn thành theo phím gõ và combo box phản ứng được, trong khi các ký tự ngoài bố cục US (tiếng Hàn, emoji) vẫn được chèn dưới dạng văn bản. `press` gửi mã phím US cho dấu câu (`.` từng là Delete, `-` từng là Insert), không để một phím tắt gõ ra ký tự, và không còn suy ra Shift từ chữ hoa, điều từng biến `Control+A` thành `Control+Shift+A`. `upload` thả tệp lên một phần tử không bao giờ mở hộp chọn tệp, kèm một cơ chế bảo vệ vô hiệu hóa thao tác thả không được xử lý — nếu không trình duyệt sẽ điều hướng trang tới tệp được thả — và báo rõ ràng khi không có gì chấp nhận nó.

- Độ trung thực quan sát của Browser Use. `scroll text=` tìm trong các khung và shadow root như `read` và `expect`, chọn một kết quả khớp trong số đó, và không còn cuộn tới một phần tử đã thu gọn. `expect.text` chuẩn hóa khoảng trắng trong một dòng nhưng giữ ngắt dòng, nên đánh dấu thụt lề khớp được trong khi hai khối riêng biệt không bao giờ gộp thành một câu. Chẩn đoán console giữ những gì trang đã ghi: đối số đối tượng đến dưới dạng bản xem trước đọc được thay vì thông điệp trống, các mục nêu tên script và dòng mà người đọc sẽ mở, và một `throw` trần không bắt được mang theo vị trí của nó. Snapshot đánh dấu `aria-hidden`, một `select` gốc thất bại liệt kê các tùy chọn mà nó tìm thấy, và `aria-labelledby` được phân giải bên trong shadow root.

- Browser Use đếm những chẩn đoán mà nó không thể chứa hết. Báo cáo trang hiển thị ba lỗi console và lỗi mạng mới nhất, trông như toàn bộ câu chuyện: mười hai lỗi đến chỉ còn ba. Báo cáo giờ nêu tổng số và chỉ tới `console` hoặc `network` mỗi khi danh sách bị giới hạn.

- Browser Use thừa nhận khi đoạn trích của trang dừng sớm. Văn bản nhìn thấy trong snapshot bị giới hạn, và báo cáo chỉ nói "condensed", nên một bài viết dài đọc như thể đoạn trích là toàn bộ trang. Cả hai đường snapshot — chụp khả năng truy cập và dự phòng DOM — giờ đánh dấu một đoạn trích bị cắt, và báo cáo nêu nó chứa bao nhiêu và nói rằng trang còn nhiều hơn.

- Tệp đính kèm báo kích thước của hình ảnh mà chúng thực sự tạo ra. Việc vừa khít một hình ảnh vào ngân sách patch thị giác cắt từng cạnh một, có thể yêu cầu một hộp mà bức ảnh không lấp đầy; bản kết xuất khi đó nhỏ hơn kích thước được báo bên cạnh, và các tọa độ ánh xạ qua kích thước đó bị lệch. Việc đổi kích thước giờ báo kích thước của hình ảnh đã tạo.

- Browser Use nói nơi một script của trang bị lỗi. `evaluate` chỉ giữ dòng đầu của lỗi trình duyệt, nên một script nhiều dòng báo `TypeError: ...` mà không có gì để định vị. Lỗi giờ mang theo khung ngăn xếp trong cùng, và bộ kiểm thử tích hợp cố định vị trí mà một throw ở dòng sau báo cáo.

- Browser Use gọi tên một PDF thay vì báo một trang trống. Mở một liên kết tới PDF xác nhận địa chỉ, nhưng guest không có trình xem cho nó, nên snapshot hiển thị một trang không tiêu đề, không văn bản và nhiễu console về một stylesheet trình xem bị chặn — không có gì nói điều gì đã xảy ra. Báo cáo trang giờ nêu tài liệu là PDF mà trình duyệt này không thể hiển thị và tệp phải được đọc từ URL của nó, và các lỗi mà thành phần đi kèm của chính Chromium gây ra cho tài nguyên `chrome-extension://` của chúng không còn xuất hiện như lỗi console hay mạng của trang. Bộ kiểm thử tích hợp bao phủ điều hướng, báo cáo yên tĩnh, và một snapshot sau đó của trang.

- Browser Use ngừng đẩy `close_tab` ra khỏi tab đang hiển thị. `list_tabs` in trang đang hiển thị với một id trang thông thường, nên nhắm `close_tab` vào nó bị trả lời bằng `unknown background tab "p12"; call list_tabs` — chính danh sách đã đưa id ra. Lời từ chối giờ nói trang thuộc về bảng trình duyệt và chỉ tới việc điều hướng nó đi nơi khác hoặc `hide`, còn các tên không liên quan vẫn báo unknown background tab.

- Browser Use nói một xác nhận rời trang thực sự đã làm gì. Một trang bảo vệ công việc chưa lưu đã chặn một lần điều hướng bằng hộp thoại `beforeunload`, và phản hồi yêu cầu `handle_dialog` — nhưng Chromium tự trả lời xác nhận đó, nên lệnh gọi luôn trả về "no JavaScript dialog is currently open" trong khi lặp lại điều hướng lặp lại cùng chỉ dẫn. Phản hồi giờ nêu rằng điều hướng đã bị bỏ và trang vẫn ở lại, rằng không còn gì để trả lời, và công việc mà trang đang giữ phải được hoàn tất hoặc loại bỏ trước; bộ kiểm thử tích hợp giữ toàn bộ chuỗi, kể cả việc điều hướng đi qua một khi lớp bảo vệ không còn.

- Giả lập locale của Browser Use đến được máy chủ. `emulate locale` chỉ đặt `navigator.language`, nên trang vẫn yêu cầu ngôn ngữ cũ và các trang web thương lượng nội dung mâu thuẫn với giả lập; giờ nó mang locale cả trong `Accept-Language`, và xóa nó khôi phục thương lượng của chính trình duyệt.

## v0.9.171 - 2026-09-18

- Khôi phục bản phát hành: artifact relay production được chuẩn bị chỉ gắn với lần chạy (`production-relay-<run_id>`) và được tải lên với `overwrite: true`. Tên đó từng mang số lần chạy lại, nhưng một lần chạy lại một phần giữ nguyên job `stage-production-web-relay` đã thành công trong khi chạy lại `deploy-production-web-relay` như một job phụ thuộc vào job thất bại, nên artifact theo số lần chạy không bao giờ tồn tại và bản triển khai chết ở "Artifact not found" trước khi chạm tới production. Đó chính là cách v0.9.170 phát hành bản GitHub và gói npm mà không triển khai web relay. `overwrite: true` giữ cho một lần chạy lại toàn bộ, nơi job stage thực thi lại, không xung đột với artifact của lần chạy trước, và cổng phát hành kiểm tra cả tên lẫn overwrite.

## v0.9.170 - 2026-09-17

- Hợp nhất system prompt. Mỗi quy tắc giờ chỉ nằm ở một nơi duy nhất: lớp dùng chung (`rules/shared/*.md`) chỉ là chính sách công cụ và mở đầu bằng `# Tool Calls` (gộp lô trước; `05-parallel-calls.md`), vai trò Lead là một tệp (`rules/lead/LEAD.md`: giao tiếp với người dùng, giao việc cho agent và thông báo hoàn tất nằm sau `<!-- tools: agent -->`, giọng điệu), và hợp đồng agent chung là một tệp (`rules/agent/AGENT.md`: chuỗi chỉ huy, không tự xác minh, tiếng Anh, dạng bàn giao). `00-general.md`, `02-persona.md`, `lead-brief.md`, `00-core.md`, `00-common.md` và `75-goal.md` đã bị loại bỏ — những câu còn giá trị của chúng được chuyển sang tệp chứa chúng, và những câu mà mô tả công cụ đã nêu (`load_tool`, `Skill`, `goal`, phê duyệt `memory`, `task wait`, outline `code_graph`, dạng lệnh gọi read, định tuyến Git, định tuyến browser/computer) chỉ được nêu ở đó. Thứ tự ưu tiên theo từng vai trò: yêu cầu rõ ràng mới nhất của người dùng đối với Lead, bản giao việc mới nhất của Lead đối với các agent. Quy tắc lời dẫn của Lead giờ kèm lý do (người dùng chỉ thấy văn bản của bạn) và yêu cầu một dòng, không đếm từ; quy tắc giao việc nói rằng agent không bao giờ thấy cuộc hội thoại, rằng các phát hiện được tổng hợp thành đường dẫn, dòng và thay đổi chính xác (không bao giờ "dựa trên các phát hiện của bạn"), và rằng kết quả của agent không bao giờ được dự đoán. Các quy tắc hành động phá hủy từng rải trên bốn mục giờ nằm trong một mục `# Destructive Actions`. Các tệp vai trò (`agents/*/AGENT.md`) bỏ các câu về blocker/bàn giao mà hợp đồng đã sở hữu; `maintainer` có thêm frontmatter name và description. Kiểu đầu ra: tiêu đề `## Depth` thay cho `## Depth Variation`, và cách diễn đạt báo cáo tiến độ chỉ nằm trong quy tắc Lead. Quy trình Default không còn mang đoạn dự phòng người đánh giá; nó đi cùng khối chế độ điều phối mà các chế độ ủy quyền chèn vào. Mô tả công cụ: `edit` không còn chỉ tới `apply_patch` trên các bề mặt đã lọc nó đi, `shell` nói Git chỉ đi tới `git` khi công cụ đó có mặt, `read`/`grep` bỏ các giới hạn byte mà runtime vẫn báo, `code_graph` nêu rằng `symbols` là outline. Các nhà cung cấp tự gửi lời nhắc theo vòng (`anthropic-oauth` dưới dạng thông điệp hệ thống theo phạm vi lượt, `cursor` qua relay của nó) khai báo `deliversRoundReminder` để kênh runtime giữ im lặng — các phiên Cursor không còn nhận lời nhắc gộp lô hai lần mỗi vòng. Kiểm tra nguồn gốc của lời nhắc gộp lô chuẩn hóa dấu phân cách đường dẫn và chấp nhận một thư mục được hiển thị như tiền tố của đường dẫn sâu hơn trong kết quả trước, nên một lệnh gọi tiếp theo trên đường dẫn mà kết quả cuối đã tiết lộ không còn bị coi là một lệnh gọi đơn lẻ không liên quan (trước đây hai lần dương tính giả mỗi phiên). Schema route của `setup` nêu `contextPercent` là số nguyên có giới hạn (executor vẫn yêu cầu bội số của 10) để Gemini ngừng nhận một placeholder enum không biểu diễn được. Các kỳ vọng kiểm thử cũ còn sót lại từ commit gộp lô được cập nhật, và hai bài kiểm thử phụ thuộc thời gian/môi trường được làm cho xác định. Kỹ năng dự án `gamerscroll-article` được giới hạn trong dự án của nó.
- Các bản phát hành GitHub giờ mang mục CHANGELOG.md của phiên bản làm ghi chú, theo sau là liên kết so sánh; bản nháp trước đây dựa vào ghi chú do GitHub tạo, vốn chỉ liệt kê các PR đã gộp và để trang chỉ có một liên kết `Full Changelog` trần vì Deploy commit thẳng vào main.
- Gộp lô công cụ: sau ba vòng gọi đơn của cùng một công cụ liên tiếp mà các lệnh gọi không cần nhau (không có đối số lấy từ kết quả trước, không có bước nào xếp sau một thao tác thay đổi; một công cụ khác sẽ khởi động lại chuỗi, nên read → shell → apply_patch không bao giờ bị báo; các lần task wait, Computer Use, bước browser và tải schema/skill không bao giờ được tính), hoặc một vòng gọi cùng công cụ chỉ khác nhau ở một trường mảng, runtime thêm một `<system-reminder>` ngắn nêu các đối số mảng trên bề mặt công cụ của phiên; nó lặp lại mỗi khi mẫu tái diễn và chỉ một vòng đã gộp lô mới xóa nó (được theo dõi là `batching_nudge`). Một `read` một tệp ngay sau một vòng grep/code_graph/glob/find đã định vị nhiều tệp nhận lại tập đã định vị theo dạng mà một lệnh gọi `read` nhận (`[{file_path, offset, limit}, …]`; mỗi tệp một read trong cùng phản hồi trên các nhà cung cấp mà schema read chỉ nhận chuỗi đường dẫn), được theo dõi là `located_sites`: một phiên Gemini 3.8 Flash đã ghi lại định vị tệp bằng grep 13 lần mà vẫn đọc từng cửa sổ một (63 lần read, 20 trong 28 tệp được đọc hai lần trở lên). Mô tả `read` và `grep` giờ nói rõ lô là gì — mọi tệp và phạm vi bạn sẽ chạm tới, trước khi chỉnh sửa, trong một lệnh gọi — và chân trang của read theo cửa sổ yêu cầu một lần read rộng hơn thay vì cửa sổ tiếp theo. Các quy tắc chung giờ nêu thứ tự làm việc trên tệp một lần (`# Tool Calls`: chỉ liệt kê khi phạm vi chưa biết → định vị mọi vị trí → một giai đoạn read gồm các cửa sổ `{file_path, offset, limit}`, ≤10 mỗi lệnh gọi → mọi chỉnh sửa trong một phản hồi → một lần xác minh) và bỏ các câu từng nêu các phần của nó ở ba nơi; mô tả `read`, `grep`, `edit`, `apply_patch` và `code_graph` rút gọn theo hợp đồng đó (code_graph từ ~150 xuống ~90 từ), và dấu hiệu giới hạn thông minh của read theo cửa sổ nêu dạng cửa sổ đã định vị; một lượt nữa cắt bớt văn xuôi tham số lặp lại các quy tắc hoặc chi tiết nội bộ (`Skill`, `find`, `cwd`, `git`, `code_graph.mode`, `grep.path`/`text`, `include_noise`, mẹo PowerShell và `timeout_ms` của shell) — bề mặt công cụ của lead giảm từ 13.4 KB xuống 12.7 KB. Các lần chạy GPT-5.6 tám tác vụ trước và sau giữ ở mức 8/8 với cùng khoảng vòng, thời gian và chi phí; hồi quy duy nhất tìm thấy trên đường (một vòng sao lưu cho đầu vào chỉ đọc và các khảo sát `git log` sau khi hai mệnh đề bảo vệ bị cắt) đã được khôi phục. Quy tắc sao lưu giờ nói bản sao đi đâu — trong cùng phản hồi với lần kiểm tra đầu tiên, không bao giờ là một vòng riêng — vì "inside the first inspection call" khiến GPT-5.6 mở 2.8 vòng chỉ để sao lưu mỗi lần chạy tám tác vụ khi lần kiểm tra đầu là một lệnh gọi `read` hoặc `git`; với cách diễn đạt đã sửa, nó không mở vòng nào và gộp mọi bản sao lưu với lần kiểm tra đó. Lời nhắc nối tiếp không còn coi một mảng trong một lệnh gọi đơn là một lô: một lần rà soát Gemini 3.8 Flash đã ghi chạy mười lăm vòng một lệnh gọi, xen kẽ các lệnh gọi `git` một và hai lệnh, và không bao giờ đạt được vì mọi vòng mảng đều đặt lại chuỗi. Kiểm tra nguồn gốc cũng nhớ sáu vòng thay vì hai, nên một danh sách tệp từ `git diff --name-only` đi từng mục mỗi vòng không còn coi mỗi mục là thứ mà diff trước đã tiết lộ. Thêm hai lời nhắc runtime: `late_locating` (một lệnh tìm kiếm không phụ thuộc vào kết quả của lần read trước đó) và `located_sites` trao một cửa sổ cho mỗi vị trí đã định vị — gồm cả các hàng `(Lstart-end)` của code_graph — tách thành nhiều lệnh gọi read khi quá mười. Các tệp chính sách route (`rules/routes/*.md`) giờ cũng khai báo một dòng `turn-reminder:` (đọc một lần trong khối `<system-reminder>` ở cuối lượt người dùng, trước phản hồi đầu tiên của lượt) và một dòng `round-reminder:` bên cạnh các quy tắc tĩnh của chúng; vòng lặp agent phân giải cái sau theo nhà cung cấp/mô hình và nó đến mô hình sau mỗi vòng công cụ — dưới dạng thông điệp hệ thống theo phạm vi lượt của Anthropic (`clear_at: next_user_message`) trên `anthropic-oauth`, mẫu mà Anthropic ghi tài liệu cho Claude Fable 5.1, hoặc dưới dạng `<system-reminder>` runtime sau các vòng gọi đơn ở nơi khác (`per_round`). Lời nhắc Fable 5.1 chuyển từ hằng số nhà cung cấp viết cứng sang các tệp route; các lịch sử đã ghi dưới câu cũ phát lại nó từng byte. Một tệp, `routes/common.md`, mang các lời nhắc gộp lô cho mọi route (tệp không hạn chế là nền; tệp nêu `models:` hoặc `providers:` bổ sung vào dòng đó cho các route của nó thay vì thay thế) — Gemini đi một lệnh gọi mỗi vòng khi kết quả công cụ đến, Grok gộp các lệnh gọi nhưng không bao giờ dùng đối số mảng: các schema công cụ đã làm phẳng của nó chỉ giữ nhánh vô hướng của mọi trường một-hoặc-nhiều (`read.file_path`, `grep.pattern`, `git.command`, …). Việc làm phẳng cho Grok giờ giữ nhánh mảng của các trường đó (một giá trị đi dưới dạng mảng một phần tử) và nói vậy trong mô tả trường, nên hợp đồng gộp lô cũng đúng trên nhà cung cấp đó. Các quy tắc chung có thêm mục `# Parallel Tool Calls` nêu hợp đồng một cách rõ ràng (các phiên Gemini 3.8 Flash đã ghi phát một lệnh gọi mỗi vòng ở 105/105 vòng; với mục đó, một lần chạy headless đã gộp bốn tệp và git trong một phản hồi). Các quy tắc gắn với nhà cung cấp/mô hình được nạp từ `rules/routes/*.md` qua frontmatter `providers:` / `models:` và được kết xuất sau các quy tắc chung trong BP1. `MIXDOG_ANTIGRAVITY_DUMP_DIR=<dir>` ghi mọi nội dung yêu cầu Antigravity (contents, tools, config; không bao giờ header hay token) để kiểm tra trên đường truyền, bản đối ứng Gemini của `MIXDOG_OAI_WS_DUMP_DIR`; `mixdog exec` cũng chuyển tiếp `MIXDOG_XAI_CACHE_TRACE` và `MIXDOG_XAI_RESPONSES_CACHE_SCOPE` cho các lần thăm dò cache xAI.
- Các yêu cầu xAI Responses không còn gửi `prompt_cache_key` theo từng phiên theo mặc định (`MIXDOG_XAI_RESPONSES_CACHE_SCOPE` giờ mặc định là `none`, giống hệt Grok Build): khóa theo phiên chia cache dịch vụ thành các nhánh riêng và ghi nhận hai lượt khởi động nguội mỗi lần chạy thay vì một, đồng thời không tái sử dụng được tiền tố giữa các phiên. `session` và `prefix` vẫn chọn được. `MIXDOG_ANTIGRAVITY_FC_MODE=AUTO|ANY|VALIDATED` ghi đè chế độ gọi hàm của Antigravity cho các lần chạy A/B, và `benchmarks/terminal-bench-2.1/analysis/tool-batching-by-model.mjs` báo tỷ lệ đa lệnh gọi và đối số mảng theo từng mô hình từ `agent-trace.jsonl`.
- `mixdog exec` gắn tài khoản OAuth được chọn trong nhóm provider-accounts của host (thông tin xác thực mà đăng nhập ghi hiện nay), quay về tệp thông tin xác thực cũ duy nhất; trước đây chỉ chấp nhận tệp cũ hoặc một `*_CREDENTIALS_PATH` tường minh, nên các host chỉ có nhóm thất bại với "credentials are unavailable". `mixdog exec` cũng không còn nằm chờ 2–4 phút sau câu trả lời trước khi phát `result`: việc xóa thư mục gốc tạm được thử lại trên Windows trong toàn bộ ngân sách rmSync (50 lần thử tuyến tính ≈ 128s, hai lần khi đường postmaster chạy lại) trong khi handle SQLite của sổ cái mức dùng và `pg.log` của một daemon ghi nhớ đang dừng vẫn còn mở. Sổ cái được đóng trước khi xóa và exec truyền ngân sách 10 lần thử (≈5.5s) (`cleanup({ rootRemovalRetries })`); một gốc còn sót được để cho bộ quét mồ côi định kỳ thay vì người gọi.

## v0.9.169 - 2026-09-16

- Code Tidy: Install giờ tải xuống các engine cốt lõi (Biome, ruff, shfmt, shellcheck, PSScriptAnalyzer) kèm tiến trình, và thẻ tích hợp liệt kê mọi engine cùng phiên bản, ngôn ngữ, nguồn và kích thước; các engine mà dự án nhặt được sau đó xuất hiện trong cùng danh sách. Các engine còn thiếu khi tidy sẽ được tải tự động theo mặc định (`tidy.downloads` vẫn tôn trọng `ask` và `never`). PSScriptAnalyzer là bản tải xuống được quản lý, xác minh sha256 từ PowerShell Gallery thay vì một module chỉ có trên host, và C# có một trình chạy dotnet-format thực sự. Sửa lỗi: tiêu đề diff của rustfmt 1.9 và đường dẫn `\\?\` được phân tích, các báo cáo Biome lớn không còn co về không phát hiện nào khi đầu ra bị chia khúc, khả năng sửa được phân loại qua `biome explain`, và quy tắc history-comment chỉ xóa những chú thích hoàn toàn là lịch sử và không bao giờ kéo dài quá chú thích (nó từng có thể xóa câu lệnh kế tiếp).
- Các hàng thanh bên dùng chung một thẻ trạng thái cạnh tiêu đề cho các tính năng tích hợp, plugin, kỹ năng, máy chủ MCP, lịch, webhook và agent: không có gì khi đã bật, nếu không thì là `Not used`, `Not installed`, `Installing… N%`, `Failed` hoặc `Not connected`. Các agent bị tắt giữ dòng mô hình của chúng.
- FastDirect từ chối đóng gói lại hoặc cài một `app.asar` có tập phụ thuộc production chưa đầy đủ và quay về bản dựng đầy đủ, nên một trình cập nhật hỏng (`Cannot find module 'graceful-fs'`) không còn bị mọi bản cập nhật gia tăng thừa hưởng.
- Các worker agent đã bị thu hồi không còn bị quét phiên hoặc danh sách agent của desktop làm sống lại; các phiên đã hoàn tất được đăng ký lại giữ thời điểm kết thúc thực của chúng, nên các lease hết hạn thay vì khởi động lại mỗi giờ.
- Các chế độ điều phối `none`, `focused`, `balanced` và `swarm` thay thế quy trình Solo và được chọn theo từng phiên; các cài đặt đã được bản địa hóa.
- Desktop: các liên kết đường dẫn cục bộ trong markdown mở trong trình soạn thảo, và trình soạn thảo mở được các tệp ngoài dự án.
- Browser Use tuần tự hóa snapshot theo từng trang và củng cố các đường ổn định và chụp.
- Computer Use: renderer lớp phủ bị treo sẽ được dừng và thay thế, trạng thái khôi phục đầu vào vẫn giữ nguyên khi chuyển đổi, và các fixture lớp phủ không còn thoát sớm trên máy một màn hình.
- Shell: các host PowerShell không còn chặn cứng `grep`, `sed` và `awk` ở bước kiểm tra trước; mô tả công cụ định tuyến công việc sang công cụ chuyên dụng. Các quy tắc, kỹ năng, README và `docs/context-efficiency.md` mới được làm mới.
- Kho lưu trữ được định dạng bằng Biome 2.5.13 (`biome.json` cố định phong cách hiện có), rustfmt, dotnet-format và PSScriptAnalyzer; các import không dùng, helper chết và export chỉ dùng trong tệp đã bị loại bỏ.

## v0.9.168 - 2026-09-16

- Đóng một phiên Computer Use luôn gửi yêu cầu giải phóng của chính nó. Việc giải phóng suy đoán của bộ hẹn giờ nhàn rỗi từng bị thừa hưởng khi nó còn đang chạy, nên một lần giải phóng sớm bị từ chối có thể để worker và các quyền giữ cửa sổ của phiên đang đóng bị ghim cho đến khi khởi động lại ứng dụng.

- Lớp phủ Computer Use: hai điều khiển, Dừng và Tiếp tục. Nút tạm dừng đã bị bỏ (chạm vào desktop đã trao quyền điều khiển cho người dùng); viên thuốc giờ hiển thị vì sao một điều khiển không khả dụng hoặc vì sao một yêu cầu thất bại thay vì phản ứng im lặng. Dừng khôi phục một lỗi dọn dẹp bị chốt khi mọi worker đầu vào đã thoát, nên host không còn cần khởi động lại ứng dụng, và việc xác nhận worker thoát chờ tối đa 5 giây thay vì 1.
- Computer Use chụp một cửa sổ từ bề mặt đã kết xuất của chính nó thay vì sao chép desktop, với ngân sách chụp có giới hạn; một lần giải phóng tài nguyên chưa xác nhận sẽ cho worker đó nghỉ. Phím và gõ ở nền được kiểm tra trước khi gửi bất kỳ đầu vào nào, nên một lộ trình không được hỗ trợ không làm gì. Một lệnh mới chờ cho đến khi lần giải phóng phiên trước được xác nhận. Dừng cũng chờ việc hủy lượt agent, độc lập với việc dọn dẹp đầu vào gốc.
- Việc chờ của Browser Use tôn trọng hủy và từ chối trộn một URL với văn bản từ tài liệu sau; khi khôi phục ảnh chụp toàn trang thất bại, thao tác sẽ dừng hẳn. Bộ chọn CSS giữ khoảng trắng bên trong, từ chối tập khớp quá lớn, và định địa chỉ duy nhất cho từng kết quả khớp. Các lượt tải xuống đồng thời dùng chung một tổng byte của phiên; yêu cầu phê duyệt mô tả hành động và địa chỉ, không bao giờ nêu giá trị biểu mẫu.
- Code Tidy là một tính năng tích hợp có thể cài đặt, giống Office: Cài đặt → Tích hợp cài và bật tắt nó, và kỹ năng `code-tidy` điều khiển công cụ `tidy`. Quét phát hiện các ngôn ngữ của dự án và phân giải từng formatter hoặc linter từ cấu hình dự án, rồi các tệp nhị phân cục bộ của dự án, PATH, hoặc bản tải xuống được quản lý xác minh sha256 (ask, auto, hoặc never). Nó chạy Biome, ruff, clang-format, shfmt, shellcheck, StyLua, gofumpt, dprint, Air và Mago, cùng rustfmt, gofmt và PSScriptAnalyzer của toolchain, và áp dụng các gói cấu trúc (xóa history-comment, `debugger`, catch rỗng, dấu TODO) trên 31 ngôn ngữ. `fix` là chạy thử trừ khi đặt apply, và việc ghi đi qua cùng đường ống như các chỉnh sửa khác. Giấy phép của các engine đi kèm công cụ.
- Người gọi và người được gọi của `code_graph` đến từ các vị trí gọi đã phân tích, không phải tìm kiếm văn bản; các tham chiếu có dạng lệnh gọi cũng dùng các vị trí đó. Một tệp nhị phân graph cũ không thể phát chúng sẽ thất bại kèm cách khắc phục là dựng lại thay vì một câu trả lời trống. Các hàng outline dùng một từ vựng loại duy nhất, đánh dấu export, hiển thị chữ ký, và lồng các thành viên dưới cha của chúng. `find_symbol` ưu tiên tệp triển khai hơn `.d.ts` đi kèm và báo khi khai báo nằm ngoài các tệp được yêu cầu. Các token định danh đến từ cây phân tích, nên một tên chỉ xuất hiện trong chú thích không còn được tính là tham chiếu. Solidity, Haskell và HCL gia nhập tập trích xuất cùng các cạnh import (24 ngôn ngữ trích xuất, 31 được phân tích). Dữ liệu vị trí gọi nằm trong một cache phụ nên cache graph chính giữ nguyên kích thước.
- Tệp nhị phân graph gốc nhúng tree-sitter 0.27 và ast-grep 0.45.3, thêm các chế độ `--scan`, `--langs` và `--outline`, và trích xuất ký hiệu, import và token định danh từ các quy tắc YAML.
- Outline dự phòng graph của trình soạn thảo desktop phân tích các hàng ký hiệu mới thành một outline lồng nhau với biểu tượng loại.
- Các câu hỏi về cấu trúc (export, chữ ký, thành viên, người gọi, người import) đi tới `code_graph` trước `read` hoặc `grep`; cách diễn đạt về song song của quy trình công cụ là một quy tắc.
- Bảo trì ghi nhớ không còn đưa các bản tóm tắt hội thoại thành hướng dẫn thường trực: không có chu kỳ thứ ba. Chu kỳ 2 rà soát lịch sử tìm kiếm để tìm trùng lặp và dòng dõi mà không ghi lại các bản tóm tắt. Ghi nhớ thường trực vẫn do người dùng biên soạn qua `memory`; `recall` tìm trong toàn bộ lịch sử theo mặc định, kể cả các hàng đã lưu trữ trước đó.
- Mức dùng Antigravity Gemini hiển thị các cửa sổ 5 giờ và hàng tuần dùng chung từ bản tóm tắt hạn mức tài khoản, không phải bộ đếm danh mục theo từng mô hình, và các yêu cầu dùng kênh hàng ngày mà không có failover host tự động.
- Ngăn Agent chỉ mở rộng các hàng bạn mở, hiển thị số lượng hậu duệ trên lead, và nói "Waiting for agents" trong khi các hậu duệ vẫn đang làm việc thay vì coi cha là rảnh hoặc đã xong.
- Ô soạn thảo cung cấp một bảng lệnh gạch chéo nhỏ cho các lệnh thường dùng (`/new`, `/model`, `/compact`, `/context`, `/goal`, `/inherit`, `/fast`); toàn bộ sổ đăng ký vẫn chạy khi gõ trực tiếp.
- Các đề cập tệp trong hội thoại vẫn là văn bản thuần cho đến khi đường dẫn được xác nhận trong Dự án sở hữu; thư mục và tài liệu vẫn mở trong hệ điều hành, và các lần mở trình soạn thảo truyền một access token.
- Danh sách mức dùng ở thanh bên căn nhãn nhà cung cấp, đồng hồ, phần trăm và thời điểm đặt lại trên một lưới; danh mục mô hình giữ bảy mục gần đây.
- Một phiên mới chờ cho đến khi các lần lưu cài đặt đang chờ hoàn tất, và các công cụ MCP đã rời khỏi danh mục hiện tại không bị gọi giữa lượt.

## v0.9.167 - 2026-09-15

- Khởi đầu phiên báo các công cụ shell phổ biến nào có mặt ("Shell tools at startup"), đo trong login shell trên POSIX và trong PATH của tiến trình trên Windows, nên mô hình không còn đoán `python` hay `python3` hoặc gọi `file` ở nơi nó không có; câu trả lời không xác định thì không hiển thị gì.
- `read` kết xuất các cửa sổ chồng lấn của một tệp một lần, không còn báo các phạm vi chỉnh sửa chưa đọc là đã giao, và không bao giờ thừa hưởng dấu "đã giao toàn bộ nội dung" cũ sau khi tệp thay đổi; các lần read mảng tôn trọng tùy chọn no-stub của chúng và mô tả nêu các giới hạn đầu ra thực.
- `git` chạy các lệnh nối bằng `&&` như một mảng có thứ tự (tới 10) thay vì từ chối chúng, và nhận ra các kho bare.
- Cache read của phiên tôn trọng danh sách cho phép công cụ, phát hiện các thay đổi chỉ ở `ctime`, không bao giờ lưu nội dung chụp trước một thay đổi giữa lúc đọc, tách riêng gợi ý offset công khai và cũ, và bao phủ các lần read mảng công khai.
- Các mảng `web_search` giữ cờ lỗi cho các thất bại một phần và toàn phần.
- Các quy tắc và mô tả công cụ tích hợp ngắn hơn với cùng hành vi: mô tả `shell` mang bản đồ lệnh→công cụ và cấm dùng tên công cụ làm lệnh shell; hướng dẫn `timeout_ms` bao gồm các kiểm tra dùng một lần; hướng dẫn Lead chỉ áp dụng với công cụ `agent` bị bỏ khỏi các quy trình không giao việc; các quy tắc yêu cầu mọi hành động độc lập mà bằng chứng hiện tại đòi hỏi trong một phản hồi, vá trực tiếp từ bằng chứng quyết định, một mẫu trước khi viết logic phân tích, và các lát có giới hạn cho dữ liệu lớn hoặc nhị phân.
- Runtime desktop được đồng bộ với công việc harness browser và computer hiện tại, và các bài kiểm thử hợp đồng công cụ được củng cố tương ứng.

## v0.9.166 - 2026-09-14

- Studio nhận ra tài khoản ChatGPT đã chọn sau khi đăng nhập nhà cung cấp và chuyển tài khoản, dùng cùng đường thông tin xác thực như chat mà không quay về thông tin xác thực của tài khoản khác.

## v0.9.165 - 2026-09-14

- Dock Quản lý mã nguồn giữ cửa sổ hàng của nó gắn với danh sách trực tiếp: một dock được dựng lại (đổi tab, từ bề mặt chạy lần đầu sang danh sách) không còn cuộn vào các hàng trống.
- Các asset phát hành macOS được tải lên qua script xóa-rồi-thử-lại trên cả hai kiến trúc, nên một lần chạy khôi phục không còn thất bại ở asset đã tồn tại trên bản nháp ẩn.
- Cổng phát hành: mọi làn chạy xanh trên các runner được lưu trữ. Linux cài NanumGothic cho PDF tiếng Hàn và LibreOffice hiện tại cho các bản rà soát đã kết xuất; kiểm tra con trỏ Windows cố định tùy chọn chuyển động của nó; các kỳ vọng kiểm thử theo sát các hợp đồng đã phát hành.

## v0.9.164 - 2026-09-14

- Nén các quy tắc chung và Lead cùng các mô tả công cụ tích hợp về cùng hành vi với ít token hơn; mô tả `shell` chỉ giữ vai trò của nó, ranh giới với các công cụ tệp/tìm kiếm/Git chuyên dụng, và hợp đồng tác vụ nền.
- Các lần chạy headless (`mixdog exec`) nêu rằng không có người dùng can thiệp giữa chừng: yêu cầu được coi là đã phê duyệt và thực hiện đến cùng trước khi báo cáo, thay vì dừng lại hỏi một câu mà không ai trả lời được.
- `apply_patch` gõ vào shell không còn bị định tuyến lại sang engine vá; mô hình gọi `apply_patch`/`edit` trực tiếp.
- Goal đã dừng được đóng lại như Goal đã hoàn thành: tin nhắn kế tiếp của người dùng sẽ lưu trữ Goal đó, và xác nhận dừng sẽ lưu trữ ngay lập tức.
- Thống kê mức dùng gán token và chi phí đo được cho từng yêu cầu trong sổ cái, và trình khám phá mức dùng trên desktop hiển thị bảng phân tích kết quả.
- Sửa lỗi giao thức của nhà cung cấp Cursor.

## v0.9.163 - 2026-09-10

- Tinh chỉnh bản địa hóa giao diện, chọn ngôn ngữ khi khởi động, menu gốc và định dạng đã dịch; giữ bootstrap ngôn ngữ web luôn mới qua các bản cập nhật.
- Củng cố quyền sở hữu đầu vào của Computer Use và các kiểm tra chỉ quan sát, xác nhận các mục tiêu văn bản Electron trước khi gõ, và cải thiện xử lý con trỏ và phiên.
- Cải thiện tìm kiếm tệp gốc và các lần read theo phạm vi, và ngăn các phép tính đang chạy đã bị vô hiệu hoặc hủy nạp lại cache kết quả.
- Bao gồm các benchmark tìm kiếm, phạm vi kiểm thử hồi quy, các cuộc kiểm toán bản địa hóa, và các sản phẩm bàn giao dự án và tài liệu được tạo ra.

## v0.9.162 - 2026-09-09

- Hộp thoại Đặt mục tiêu mở ở giữa ngăn có ô soạn thảo đã gọi nó, chỉ làm mờ ngăn đó; các ngăn anh em vẫn hiển thị và dùng được và thanh tiêu đề không còn bị làm mờ. Ngoài một ngăn, nó quay về lớp cửa sổ.
- Một ngăn đang focus không còn che tay cầm chia ở cạnh của chính nó: ngăn trình duyệt (hoặc bất kỳ ngăn focus nào) lại có thể đổi kích thước từ ranh giới trái/trên.
- Web fetch báo một giai đoạn hết thời gian ở hạn chót tổng là `FETCH_TIMEOUT` thay vì `STAGE_TIMEOUT`.
- Computer Use mặc định chuyển đầu vào ở nền cho đầu vào ngữ nghĩa được hỗ trợ; `foreground_unavailable` giờ yêu cầu người dùng kích hoạt cửa sổ đích thay vì mô tả lỗi khóa nền trước.
- Lần chạy phát hành v0.9.162 dừng ở cổng kiểm thử và không phát hành gì; các ghi chú của nó bên dưới được giao trong bản phát hành này.

- Mixdog giờ được cấp phép theo Apache-2.0 thay vì MIT. Các thành phần bên thứ ba giữ giấy phép và thông báo ghi công hiện có của chúng.

- Browser Use và Computer Use hỏi một lần cho mỗi phiên trước lệnh gọi trực tiếp đầu tiên. Lệnh gọi `browser`/`browser_devtools` hoặc `computer` đầu tiên mà mô hình thực hiện trong một phiên đi qua lời nhắc phê duyệt công cụ cùng hành động nó muốn thực hiện; cho phép nó bao phủ phần còn lại của phiên, từ chối trả lý do cho mô hình kèm chỉ dẫn không thử lại, và khởi động lại sẽ hỏi lại. Các phiên không có giao diện phê duyệt (headless, do agent sở hữu) không bị chặn. `setup set_first_use_approval name:browser|computer enabled:false` tắt nó theo từng khả năng, và `MIXDOG_BRIDGE_FIRST_USE_APPROVAL` ghi đè theo từng tiến trình.

- Browser Use gộp hai cử chỉ vào những cử chỉ bên cạnh chúng. Một checkbox hoặc radio được đặt bằng `fill` với `checked` thay vì `text` — cho một điều khiển, một mục `fields`, hoặc một bước `sequence` — nên hành động `check` riêng đã bị bỏ; và `forward` bị bỏ, vì snapshot trước đã cho thấy URL để `navigate` tới trong khi `back` vẫn là một cử chỉ. `locate` và `extract` được giữ: cái đầu là tìm kiếm trực quan (pixel) không có tương đương ngữ nghĩa, cái sau đọc các hàng qua các khung và shadow root mở mà `evaluate` không với tới.

- `capture` của Computer Use bỏ các núm `quality`, `maxWidth` và `max_ocr_words`: các mặc định đã tinh chỉnh của host được áp dụng (chất lượng JPEG, chiều rộng thu nhỏ, và giới hạn từ OCR mà ngân sách phần tử đã giới hạn sẵn), và chi tiết không đọc được là việc của `zoom` thay vì mã hóa lại. Các bộ lọc phần tử (`query`, `role`, `visible_only`, `include_noninteractive`, `continuation`) và hình học di chuyển `window` giờ nói chúng làm gì thay vì đi kèm schema mà không giải thích.

- Browser Use và Computer Use nêu nấc của chúng trên thang công cụ ở nơi mô hình quyết định. Mô tả `browser` mở đầu bằng "last resort: prefer web_fetch, an MCP tool, or a CLI in shell", `computer` bằng "last resort after an MCP tool, shell/CLI, and Browser Use; never a stand-in for a page action browser refused", và các quy tắc chung cùng hai kỹ năng mang cùng thang đó, nên một dịch vụ có API hoặc CLI được tiếp cận qua đó thay vì qua màn hình. Không mô tả nào dài thêm: thang thay thế cách diễn đạt mà các kỹ năng vốn đã sở hữu.

- Browser Use là hai công cụ. `browser` giữ công việc trang hàng ngày — navigate, snapshot, read, click, fill, biểu mẫu, hộp thoại, tab, tải xuống, đọc console và network — trong khi các điều khiển nhà phát triển `emulate`, `cookies`, `storage`, `intercept`, `init_script` và `performance` chuyển sang công cụ trì hoãn `browser_devtools`, vốn điều khiển cùng các trang và đăng nhập và nạp schema ở lần gọi đầu. Schema hàng ngày bỏ 33 trường chỉ các hành động đó dùng (thuộc tính cookie, định vị địa lý, giới hạn CPU, nội dung intercept, tùy chọn trace), ghi chú trường của mỗi công cụ chỉ nêu các hành động của riêng nó, và một lệnh gọi tới sai công cụ bị từ chối kèm công cụ cần gọi. Host, sổ đăng ký hành động, chính sách phê duyệt và bộ kiểm thử tích hợp giữ một hợp đồng hành động dùng chung duy nhất.

- Các schema công cụ tích hợp chỉ nêu hợp đồng. Mô tả và ghi chú trường của các công cụ `office`, `computer`, `media` và `setup` bỏ các câu về phương pháp và chính sách mà kỹ năng của chúng vốn đã sở hữu — gộp lô, khi nào snapshot hoặc `describe`, sửa một kết quả kiểm toán trong cùng lượt, tái sử dụng `design.content`, xử lý macro, không sắp xếp lại, nội dung màn hình không bao giờ cho phép một hành động, thăm dò video, quy trình phê duyệt xóa — giúp loại khoảng 2.2 KB (office −878 B, computer −492 B, media −432 B, setup −424 B) khỏi bề mặt công cụ gửi mỗi lượt. Các kỹ năng pptx, xlsx và pdf giờ mang các quy tắc từng chỉ nằm trong schema (một lô các thao tác đã biết, `describe` chỉ cho trường chưa biết, nội dung tài liệu không đáng tin), và kỹ năng computer-use nêu hợp đồng gọi một lần thay vì lặp lại từng câu schema.

- Browser Use cần ít lệnh gọi hơn cho mỗi tác vụ. `click`, `fill`, `type`, `select`, `hover`, `upload` và `scroll` — cùng mọi mục `fill.fields` và bước `sequence` — chấp nhận `target` không cần snapshot (`{role, name}`, `{name}` hoặc `{selector}`) thay cho `ref`: host tự quan sát trang, chỉ tác động khi có đúng một kết quả khớp (nhiều kết quả khớp chuỗi con được phân giải về kết quả khớp nguyên văn duy nhất), và một target mơ hồ thất bại kèm các ứng viên và ref mới của chúng. `query` trên `snapshot`, `read` và `wait` khớp các từ khóa cách nhau bằng khoảng trắng với OR (kết quả khớp mọi từ khóa xếp trước) và nhận biểu thức chính quy `/pattern/i`, và một bộ lọc không khớp gì nói nó đang lọc bao nhiêu phần tử hoặc ký tự. Các điều khiển trong suốt hoặc pointer-events:none không còn bị từ chối hoàn toàn: một checkbox ẩn được nhấp qua label của nó, và bảo vệ đích đầu vào chấp nhận kích hoạt của label. `fill` trên trình soạn thảo `contenteditable` thay thế nội dung như đầu vào đã gõ trên một thao tác chọn tất cả thay vì ghi đè DOM của nó. Các phản hồi ghi chú "No observable change" khi một cử chỉ để nguyên tài liệu, URL và giá trị điều khiển, `brief:true` chỉ liệt kê các phần tử mới hoặc đã thay đổi kể từ lần quan sát trước, lỗi console được báo một lần khi mới, và một hậu điều kiện vốn đã đúng là cảnh báo thay vì lỗi. Snapshot đánh dấu các input tệp bằng `file-input`, `accept=…` và `multiple`; ảnh chụp toàn trang neo các phần tử fixed và sticky trong luồng cho lần chụp; và cookie phiên được lưu mã hóa bằng keychain của hệ điều hành và khôi phục khi khởi chạy để các đăng nhập sống sót qua khởi động lại ứng dụng.

- Phần chrome phía trên ô nhập prompt — viên Mục tiêu, tiến trình runtime, phê duyệt công cụ, thanh ngữ cảnh bản nháp và khe xem lại lượt — giờ nằm trong một `ComposerDock`, và bản ghi hội thoại không còn nhấp nhô khi phần chrome đó được giải quyết: khe xem lại vẫn được giữ chỗ trong khi lần đọc worker có thẩm quyền đầu tiên của một phạm vi đang diễn ra, nên một diff đến sau khi bản ghi đã hiển thị lấp đầy hình học hiện có thay vì đổi kích thước viewport lần nữa. Không gian được giải phóng không bao giờ bị giữ bằng bộ hẹn giờ. Host desktop cũng ngừng đọc lại cả phiên sau mỗi prompt được chấp nhận (khôi phục "missing baseline" trong nhật ký daemon): một khung phản hồi hoặc làn lặp lại phiên bản mà phép chiếu đã giữ là trạng thái đã áp dụng, không phải đường cơ sở bị chéo. Các lần bật/tắt gắn/gỡ viên Mục tiêu có thể truy vết dưới `MIXDOG_DESKTOP_PERF=1`.

- Viên Goal không còn tự bật ra rồi biến mất. Hai đường công bố gây ra nhấp nháy: nhịp route 2s đọc bản ghi Goal thô trong khi kho lưu trữ đầu vào người dùng của một Goal đã hoàn thành vẫn đang được ghi, nên viên đã cho nghỉ quay lại trong một khung hình; và trên Windows một lần đọc Goal rơi vào giữa lúc thay thế tệp nguyên tử (`EPERM`/`EACCES`/`EBUSY`, hoặc lần ghi đang chạy của chính runtime) hiện ra là "no Goal" cho khung hình đó. Các lần công bố route giờ đọc Goal qua mặt nạ lưu trữ goal-continuation, và kho Goal trả lời các lần đọc như vậy từ bản ghi đã commit gần nhất.

- Browser Use không còn dừng để chờ phê duyệt: hộp thoại "Cho phép một lần" trên desktop từng bảo vệ `upload` và `clear` cookie/localStorage dùng chung đã bị bỏ, trường `confirm` rời khỏi hợp đồng công cụ browser, và kỹ năng browser-use bỏ các quy tắc đồng ý trong hội thoại của nó. `MIXDOG_BROWSER_CONFIRM_ACTIONS` và `MIXDOG_BROWSER_DENY_ACTIONS` vẫn là cách duy nhất để xác nhận hoặc từ chối các hành động được nêu tên.

- Cột đọc của ngăn — ô soạn thảo, bản ghi hội thoại và dock Studio — không còn chờ một ngăn 1536px giãn ra: từ 768px nó giữ 800px cho đến khi ngăn vượt 1000px, rồi theo 80% của ngăn tới trần 1000px ở 1250px, nên các cửa sổ 1536/1680 và 1920 khi mở bảng bên thôi đỗ lại ở 800px, và một thanh chia vượt qua bước không còn làm cột nhảy 200px.

- Bảng Phiên mở đầu bằng hai hàng khởi chạy cố định, `New task` (Tác vụ mới) và `New Studio` (Studio mới), ghim phía trên danh sách phiên. Do đó Studio rời thanh hoạt động: mục thanh chỉ để khởi chạy của nó và các ngoại lệ khởi chạy trong bố cục chế độ xem bên, dock ngăn và các nút bật tắt dock bị loại bỏ, và bố cục thanh đã lưu bỏ id `studio` khi nạp.

- Đích Quy trình của thanh hoạt động gộp vào bảng Dự án: thanh công cụ `Project | Workflow` (Dự án | Quy trình) — công tắc phần của bảng Tiện ích mở rộng, nay dùng chung như một thành phần `SidebarSectionToolbar` — chuyển giữa danh sách dự án và các gói quy trình, agent mặc định và định nghĩa agent; nút `+` ở tiêu đề theo tab Dự án; `/workflow` và `/websearch` mở tab Quy trình; và bố cục thanh đã lưu bỏ chế độ xem `workflows` đã loại bỏ khi nạp.

- Bộ công cụ của kỹ năng pptx có thêm một từ vựng thiết kế theo kiểu các hệ thống thiết kế dựa trên token: `palette()` suy ra ba độ đậm đường kẻ (`lineSubtle`, `line`, `lineStrong`) và bốn màu trạng thái (`T.state.positive | warning | critical | informative`, mỗi màu dưới dạng `solid` / `weak` / `text`, đảm bảo tương phản và giữ dưới dải bão hòa của bộ rà soát để một cột kết luận không bao giờ kích hoạt `accent_hue_overuse`); mọi khoảng cách nằm trên một thang khoảng cách (`SPACE`) được đặt tên theo quan hệ (`GAP.bind` / `within` / `between`, `GUTTER`, `PAD`, `M`); mỗi vai trò văn bản mang một leading cố định; các hạt lặp lại (huy hiệu, callout, dải chevron, stat, bảng) đọc cấu trúc của chúng từ `SPEC` với các biến thể `tone`, một bước thang `stat` và một helper `statBand()`; biểu tượng ánh xạ tới bốn dải kích thước; và một `references/writing.md` mới cố định các quy tắc về câu, văn phong, số, ngày, tiền, đơn vị và chỗ trống cho bản dịch, được liên kết từ các kỹ năng docx và xlsx. Mỗi hạt spec ký hình dạng của nó, và biên nhận bố cục đọc lại các chữ ký (`slides[].specs`, `deck.specs`: số lượng, slide, biến thể, cấu trúc) nên một hạt có cỡ chữ hoặc kiểu chữ lệch giữa các slide hiện ra như một cấu trúc thứ hai.

- Các token thiết kế Office suy ra cùng bốn màu trạng thái (`positive`, `warning`, `critical`, `informative`, mỗi màu có một trường `Weak` và một bước `Text`, kiểm tra tương phản với canvas, bảng sáng và trường); các cổng quyết định docx và xlsx vẽ Release và Stop trên các trạng thái positive và critical thay vì một màu sắc nguyên văn và điểm nhấn thứ hai, và `calloutTone` của một mục `compose_document` đặt callout của nó lên một trạng thái. Vùng in của một dashboard `compose_sheet` giờ theo bảng quyết định, nên một cổng Stop ở cột ngoài canvas không còn bị cắt khỏi trang đã kết xuất và xuất ra.

## v0.9.161 - 2026-09-06

- Các cuộc kiểm toán Office đo Arial, Helvetica, Times New Roman, Courier New, Calibri, Cambria và Georgia bằng các phông mở tương thích số đo (Liberation, Arimo/Tinos/Cousine, Carlito, Caladea, Gelasio) ở nơi bản gốc chưa được cài, thay vì báo phông không khả dụng và ước lượng độ vừa khít — một máy Linux có các phông Liberation giờ kiểm toán một bản trình bày như Windows. Gói gốc có thêm các làn `test:slow` và `test:live`, và các làn runtime của CI cài các phông Liberation.

- Các commit Quản lý mã nguồn nhận phần tóm tắt gõ tay cộng với phần mô tả tùy chọn: các preset thông điệp commit, kiểm tra định dạng, tự động hoàn thành và tạo bằng AI rời khỏi thẻ Git & GitHub và biểu mẫu commit, và các tùy chọn `desktop.git` cũ không còn được đọc hay ghi.

- Computer Use bỏ trình soạn thảo ủy quyền ở phía cài đặt (khóa cửa sổ và hành động, hết hạn): nó vẫn không hạn chế theo mặc định với các bảo vệ thường trực — bảo vệ đầu vào, xử lý nâng quyền, người dùng giành quyền, bảo vệ môi trường — và một tệp ủy quyền đã lưu không còn có thể hết hạn thành bị khóa ngoài. Việc thu hẹp trong tiến trình vẫn còn cho host nhúng qua `MIXDOG_COMPUTER_POLICY_FILE` và `host.updateAuthorization`, không có gì được lưu, và việc xuất chẩn đoán lỗi vẫn giữ. Công cụ có thêm `wait_for_user`: khi người dùng giành quyền điều khiển, mô hình chờ một khoảng có giới hạn rồi chụp trạng thái mới thay vì đoán về quyền.

- Mọi thẻ Tiện ích mở rộng và Tích hợp mở cùng một hộp thoại chi tiết — tấm nhận diện và tiêu đề, các mục theo cùng một nhịp, một chân trang có hành động phá hủy đặt bên trái, một kiểu nút hành động — và các hộp thoại thêm/sửa Dự án cũng gia nhập. Thẻ Git & GitHub mang tài khoản GitHub (đăng nhập gh bằng mã thiết bị); thẻ Local Provider liệt kê các mô hình đã cài với kích thước, ngữ cảnh và trạng thái chạy, một mục Tải mô hình cho việc giải phóng khi nhàn rỗi, và các thông tin trực tiếp (bản dựng runtime, GPU, bộ nhớ trống, máy chủ), trong khi việc sửa chữa và xác minh vẫn do chat điều khiển qua kỹ năng local-provider. Thông tin trạng thái/nền tảng rời khỏi các hộp thoại vì nút điều khiển ở tiêu đề và huy hiệu danh sách đã nói rồi. Các stylesheet tiện ích mở rộng được tách thành `extension-list.css`, `extension-dialog.css`, `extension-editors.css` và `rail-controls.css`.

- Goal: tiếp tục một Goal đã tạm dừng và bắt đầu tác vụ đã được phê duyệt của nó là một lần ghi bền vững — `resume` chấp nhận cập nhật và bổ sung tác vụ, đánh dấu một tác vụ `in_progress` sẽ tiếp tục Goal, và việc ghi sổ đơn thuần không bao giờ cấp phê duyệt. Trạng thái của một Goal đã tạm dừng đến được mô hình khi yêu cầu được chuẩn bị, sau khi nạp, thay vì một lời nhắc dùng một lần trên câu trả lời của người dùng, nên không lượt nào có thể mất thông tin rằng một Goal đang chờ.

- Điện thoại đồng bộ các khung nhìn khi kết nối lại: sau bắt tay bảo mật, trình duyệt hỏi desktop một đường cơ sở nhất quán cho các phiên đang mở (snapshot, danh sách phiên, nhóm agent, trạng thái phiên) và các công bố trực tiếp được giữ lại cho đến khi nó đến, nên một điện thoại kết nối lại không còn vẽ bản ghi hội thoại cũ hay bỏ lỡ phần cuối của một lượt. Bản ghi hội thoại giao cho điện thoại bỏ tài liệu phát lại của nhà cung cấp ở cả delta lẫn đường cơ sở.

- Việc tạo tác vụ mới vẫn an toàn khi kết nối từ xa bị ngắt: mỗi yêu cầu mang một biên nhận bền vững, nên một lần thử lại sau khi hết thời gian hoặc kết nối lại rơi vào cùng phiên đã giữ chỗ thay vì tạo bản sao, và bộ theo dõi kho dự án tự khôi phục và đối chiếu danh mục trong lúc nó ngừng.

- Các cuộc hội thoại và thanh tab hiện ra mà không giật: một bản ghi hội thoại đã ghé thăm hiển thị khi các hàng nhìn thấy và offset cuối khớp nhau qua các khung hình (giới hạn trong một giây, nên phát trực tiếp hay phông chậm không bao giờ che nó), và một thanh tab quyết định tràn dựa trên bố cục đích thay vì một tab đang giãn nửa chừng.

- Các hành động danh mục Local Provider (`searchLocalProviderModels`, `inspectHuggingFaceModel`, `registerHuggingFaceModel`) tồn tại trên bề mặt phiên mà daemon phân giải chúng, nên một lệnh gọi setup định tuyến qua desktop không còn thất bại như một hành động phiên không khả dụng.

- Các danh mục ngôn ngữ giao diện desktop đồng bộ trở lại với renderer: các chuỗi mà các khung nhìn quản lý mã nguồn và lệnh gạch chéo đọc qua `t()` bị thiếu ở mọi danh mục (tab hiện "History" bằng tiếng Hàn), các cụm tiếng Hàn của gói dịch cũ đã loại bỏ được chuyển vào `ko.json` để các nhãn động ("Ln 42", "Callers of …") lại được dịch, và các chuỗi menu và hộp thoại gốc được tạo từ cùng các danh mục. Tiếng Hàn đầy đủ; mười ngôn ngữ còn lại quay về tiếng Anh cho các cụm mới hơn cho đến khi được dịch.

- Bản dựng trình nhập trình duyệt thay thế một bản checkout upstream viết dở trong TEMP thay vì thất bại vì nó. Bộ kiểm thử: các suite renderer có thể import các module kéo theo stylesheet tính năng (một import `.css` phân giải thành module rỗng dưới Node), kiểm tra import daemon từ artifact đã dựng chạy ở làn live sau khi dựng, và các fixture đường dẫn kho cài đặt phân giải theo ngữ pháp đường dẫn của chính host.

- Kỹ năng và runtime pdf áp dụng quy trình kiểm tra trước của các kỹ năng PDF tham chiếu. Đọc: một snapshot báo `encrypted` và `passwordRequired` thay vì lỗi riêng của pdf-lib, `open`/`snapshot` với `password` đọc văn bản của tệp bị khóa trong lệnh gọi đó mà không giữ mật khẩu, mọi chỉnh sửa trên tệp mã hóa chỉ tới `secure` → decrypt, các trang mang kích thước và độ xoay của chúng, dấu trang trả về dưới `outline` cùng trang mà mỗi dấu mở ra, và việc trích xuất văn bản (snapshot office, tệp đính kèm chat, công cụ read) giữ cuối dòng là ký tự xuống dòng nên đoạn văn và hàng bảng còn nguyên. Biểu mẫu: các trường hiển thị loại `text|checkbox|radio|dropdown|optionlist`, `options`, `readOnly` và `multiline` mà việc điền cần; `fill_form` nêu tên một trường hoặc tùy chọn không xác định cùng những gì tồn tại và báo `filled`; `add_form_field` và `create` chấp nhận `optionlist`, `required`, `readOnly`, `maxLength` và `fontSize`; lint đánh dấu một ô quá nhỏ để dùng (`formIssues` khi create, `field_too_small` trong `issues`); `preview_fields` ghi một bản sao với mọi trường và mọi ô đề xuất được viền và đặt tên để một bản kết xuất cho thấy vị trí trước khi điền; một dropdown hoặc danh sách có tùy chọn tiếng Hàn không còn thất bại khi tạo vì widget được vẽ bằng phông nhúng ngay từ đầu; và một trường nhiều dòng mặc định 11 pt thay vì kích thước tự động của pdf-lib, vốn vẽ dòng đầu rất lớn và bỏ phần còn lại. Phông: `create`, `add_text`, `watermark`, `fill_form` và OCR tự nhúng một phông Unicode đã cài khi văn bản là tiếng Hàn, CJK, Cyrillic hoặc Hy Lạp (`pdf-fonts.mjs`; `fontPath` vẫn quyết định; `detect` nêu tên phông là `portable.pdfUnicodeFont`). Ghi: `create` ngắt văn xuôi không có khoảng trắng theo ký tự, tôn trọng `\n`, ngắt dòng ô bảng và tăng hàng, lặp lại tiêu đề sau ngắt trang, đánh số đầu ra nhiều trang, và chấp nhận `columnWidths`, `level` của tiêu đề, `align` của ảnh, `orientation`, `footer` và nhiều khổ trang hơn. Chỉnh sửa: `merge_pdf` nhận `sources:[path | { path, pages, title }]`, `index` và `bookmarks:true`; `add_bookmark` ghi một mục outline; `extract_pages` ghi ra `output` và `split_pages` ghi một tệp đánh số cho mỗi trang hoặc mỗi `every` trang mà không chạm tài liệu của phiên; `extract_attachment` trích xuất các tệp nhúng mà vẫn giữ nguyên nội dung; `rotate_pages` cộng vào độ xoay hiện tại; `delete_pages` giữ lại một trang; `compress` báo `bytesBefore`/`bytesAfter`; `add_text` nhận `align:'center'|'right'` và đánh số một tệp có sẵn qua `{page}`/`{pages}`; `highlight` đánh dấu mọi kết quả khớp của `find` (hoặc một ô; `wholeWord`, `regex` và `first` thu hẹp) bằng một dấu trộn nhân giữ cho văn bản đọc được; `add_link` đặt một liên kết vô hình lên một kết quả khớp mở một URL hoặc trang khác, hoặc với `urls:true` làm mọi địa chỉ http(s) trong văn bản tự mở; `stamp_image` vừa trong lề trừ khi được đặt kích thước; `issues` không còn báo một trang quét hai lần và nêu tên nội dung chủ động (`active_content`: JavaScript, Launch, hành động khi mở, liên kết tới tệp hoặc các lược đồ không phải web) mà không đi theo nó. Phân tích: `pdf-layout` với `query` chỉ trả về các kết quả khớp cùng ô của chúng; các ô văn bản của nó theo dòng chữ trên các trang xoay và với văn bản chéo, nó và snapshot báo `origin` khi hộp trang không bắt đầu ở 0,0. Các dấu theo `find` đảo ngược phép biến đổi hiển thị để xử lý cả độ lệch gốc và độ xoay trang 90/180/270 độ mà không định hướng lại tài liệu; `first:true` giữ thứ tự hàng của tài liệu ở mọi độ xoay. Layout liệt kê liên kết của mỗi trang (`url` hoặc `page` đích) và thêm các đường kẻ (`lines`) và `boxes` của mỗi trang (các ô vuông nhỏ được đánh dấu `checkbox`), thứ mà việc điền một biểu mẫu không có trường cần; `pdf-tables` đọc một bảng có viền từ các hình chữ nhật ô của nó (`source:'ruled'`, ô được ngắt dòng còn nguyên) trước khi đoán theo căn chỉnh văn bản (`source:'alignment'`) và ghi một CSV cho mỗi bảng khi có `output:<dir>`, như `pdf-images` ghi các tệp PNG và báo mỗi bức ảnh nằm ở đâu trên trang; OCR làm mỗi từ vô hình vừa với ô của nó để lớp văn bản giữ khoảng trắng đơn. Xem trước trang (`render`, `qa`, `finalize`) trao cho pdf.js các phông chuẩn đi kèm, nên một trang đặt bằng Helvetica hay Times không còn bị kết xuất giãn chữ. Bộ điều hợp được tách thành `pdf-writer`, `pdf-forms`, `pdf-draw` và `pdf-fonts`, và kỹ năng được viết lại thành kiểm tra → tạo → chỉnh sửa → bảo mật → xác minh với yêu cầu qpdf (PATH hoặc `MIXDOG_QPDF_PATH`), lưu ý về bit quyền, và giới hạn văn bản tại chỗ được nêu rõ.

- Kỹ năng và runtime xlsx áp dụng các nguyên tắc lập mô hình mà người đọc kỳ vọng ở một bảng tính: một cuộc kiểm toán công thức không phụ thuộc backend (dùng chung bởi `issues` di động và bản rà soát chất lượng) báo tham chiếu trang tính nhiều từ không có dấu nháy, liên kết tới sổ làm việc ngoài, phần trăm lưu dạng số nguyên, năm có dấu phân cách hàng nghìn, và một con số lưu dạng văn bản cho mọi sổ làm việc (cộng, như thông tin, một trang tính dài có tiêu đề chưa cố định và một cột bảng gồm số ở định dạng General), và dưới `auditProfile:'financial-model'` một tỷ lệ viết thẳng trong công thức, một phép chia không bảo vệ, một công thức đơn lẻ phá vỡ mẫu hàng hoặc cột của nó, một tham chiếu đơn vượt quá phạm vi đã điền của trang tính (lỗi lệch một mà vẫn tính lại sạch), một hằng số cứng trong hàng công thức, và các đầu vào không phân biệt được với công thức, cộng với một đầu vào mà công thức đọc nhưng không có ghi chú nguồn và một phép đối chiếu trên trang Checks có giá trị FALSE — trên cả hai backend, vì `issues` của Excel giờ gộp cuộc kiểm toán chung vào các phát hiện của chính host. Snapshot hiển thị định dạng số, phông, màu và nền của từng ô có kiểu (các số nguyên BGR của Excel được chuẩn hóa về cùng dạng RRGGBB), ghi chú cũ theo từng ô và từng trang tính, bảng Excel theo từng trang tính (các bản ghi trong một bảng là dữ liệu mà bảng cung cấp, nên cuộc kiểm toán chỉ yêu cầu ghi chú ở các giả định ngoài nó), các vùng hợp nhất và ngăn cố định theo dạng của Excel, giá trị boolean là boolean, `defaultStyle` của sổ làm việc, và một bản tóm tắt `document.conventions` (phông mặc định, các phông đang dùng, định dạng số theo cột, dấu đầu vào, đầu vào mẫu) để một chỉnh sửa khớp với quy ước của chính tệp; `set_formula` đặt dấu nháy cho các tên trang tính nhiều từ mà sổ làm việc có (và, trên cả hai backend, mọi tên nhiều từ viết trước `!` và một tham chiếu) và báo `normalizedFormula`, việc tính lại của LibreOffice trả về `status` kèm `totalErrors`, một `errorSummary` theo loại lỗi và ô, và các `unparsedFormulas` mà LibreOffice ghi lại bằng chữ thường, và `finalize` từ chối một sổ làm việc có lần tính lại tìm thấy bất kỳ lỗi nào ngay cả khi bước rà soát bị bỏ qua. Kỹ năng viết lại các quy tắc của nó quanh không có lỗi công thức, công thức hơn kết quả dán, đặc tả nguyên văn, giả định có tài liệu, chú giải điền, và khớp quy ước của tệp có sẵn, với `references/model-conventions.md` cho màu, định dạng số, cấu trúc, trang Checks và nguồn dẫn.

- Kỹ năng pptx mở đầu bằng một bảng lộ trình — một bản trình bày mới là một script `author`, một bản có sẵn là `open` → `snapshot` → `batch`, và đọc là một `snapshot` phân trang hoặc trình trích xuất nguồn — và phân giải đường dẫn script của nó qua `${MIXDOG_SKILL_DIR}`, nên QC trang, bộ rà soát độc lập và `source-extract.mjs` (chuyển vào kỹ năng kèm một bài kiểm thử) chạy từ bất kỳ Dự án nào. Phần chỉnh sửa nêu các cạm bẫy mà runtime thực sự có: một slide nhân đôi dùng chung phần biểu đồ với nguồn của nó, trang trí mẫu vẫn ở nơi số dòng của placeholder đặt nó, và một script khai báo `pres` riêng thừa hưởng canvas 10 × 5.625 in của pptxgenjs. Các kỹ năng docx, xlsx và pdf thêm các cụm kích hoạt mà người dùng thực sự viết ("Word", "Excel", "PDF 읽어", "PDF 만들어"), và kỹ năng docx nói một snapshot hiển thị ngắt dòng như thế nào.

- Chỉnh sửa PowerPoint bằng backend đa nền tảng phân giải đích quan hệ của biểu đồ như gói làm: pptxgenjs ghi nó là tên phần tuyệt đối (`/ppt/charts/chart1.xml`), điều mà `set_chart_data` và các thao tác biểu đồ khác trên một bản trình bày đã soạn từng báo là thiếu phần. Các snapshot của backend đa nền tảng giờ giữ ngắt dòng và cuối đoạn là ký tự xuống dòng — văn bản hình và ghi chú của bản trình bày, và văn bản đoạn, ô, bình luận, bản sửa, ghi chú và điều khiển nội dung của tài liệu Word — thay vì dính "4주차" và "잔존율" lại với nhau.

- Các thanh tab của ngăn tạo hiệu ứng khi thêm và đóng theo đồng hồ chrome: một tab mới lớn dần từ không trong khi các tab lân cận co lại, nên dãy không bao giờ tràn thanh rồi trượt lùi, và một tab đã đóng thu gọn tại chỗ trong khi các tab còn lại lướt vào chỗ của nó thay vì nhảy. Một bản nháp được nâng thành phiên của nó vẫn đổi ngay lập tức, và thanh bỏ trạng thái giữ độ rộng không dùng.

- Việc soạn Office có thêm ba cấu trúc chất lượng đầu ra: `author` và `batch` trả về một `audit` đã đo (vừa khít, biên, tương phản, khoảng cách, gói) với số lượng theo từng slide và một yêu cầu sửa ngay trong lượt có đếm số vòng; `author` từ chối tạo bản trình bày có số liệu không được chứng minh bằng dữ kiện (`facts_gate`) trừ khi bản tóm tắt khai báo `facts: sample`, điều giữ lời công bố số liệu minh họa xuyên suốt qa và finalize; và kỹ năng pptx đi kèm `scripts/qc-pages.mjs`, một bộ sửa theo từng trang chạy một phiên mới cho mỗi slide chỉ với công cụ office và chỉ nhận bản sao làm việc của nó khi các lỗi đã đo của trang không tăng và không slide nào khác thay đổi.

- Các kỹ năng tách dòng liệt kê của chúng thành một mô tả một câu và một cụm kích hoạt `when_to_use`; danh sách kỹ năng của mô hình hiển thị `description — trigger` cắt ở 250 ký tự, trình soạn thảo kỹ năng có thêm một trường Điều kiện kích hoạt riêng, bộ xác thực skill-creator cảnh báo khi một dòng liệt kê sẽ bị cắt, và mọi kỹ năng tích hợp được viết lại theo dạng mới.

- Đảo Mục tiêu của phiên căn danh sách tác vụ với tiêu đề đã thu gọn, ngăn các hàng bằng đường kẻ mảnh, và thu gọn khi nhấp ra ngoài hoặc nhấn Escape.

- Bề mặt điện thoại theo chrome của desktop: đồng hồ ngữ cảnh nằm cạnh nút chọn mô hình của ô soạn thảo, các dấu thanh công cụ dùng chung họ lucide, và bảng bên phải mở như một đơn vị dock với tiêu đề mang cùng các nút chuyển chế độ xem như thanh trên desktop.

- Các kỹ năng tích hợp được phát hành từ một nguồn kỹ năng đi kèm, và các hướng dẫn Office trở thành các kỹ năng pptx, docx, xlsx và pdf được điều khiển bởi tính năng mà chúng vận hành. Cài đặt nhóm các kỹ năng phụ thuộc, máy chủ MCP và hook dưới plugin hoặc tính năng tích hợp của chúng.

- Office soạn các bản trình bày PPTX từ các script pptxgenjs với hướng dẫn thiết kế, bộ helper, menu bố cục và QC hình ảnh do mô hình dẫn dắt, và chịu được sự khác biệt về thứ tự phần tử con của bản trình bày và biểu đồ.

- Các lệnh gọi công cụ ép các đối số văn bản JSON về dạng schema đã khai báo, kể cả schema đăng ký nội bộ.

- Browser Use tách chính sách URL, tab, phân vùng, che giấu và script snapshot thành các module chuyên biệt; Computer Use tinh chỉnh mô hình lớp phủ, backend đầu vào và điều phối phiên.

- Khởi động trước desktop, khôi phục dock bên, thời điểm đặt lại mức dùng, các tệp khám phá do bridge sở hữu và khôi phục truyền tải phiên giữ cho khởi động nguội và kết nối lại luôn nhanh. Các bản triển khai FastDirect khởi động trước runtime đã cài.

- Trình chạy kiểm thử tách các tầng nhanh, chậm và live kèm báo cáo thời gian; các kho phiên lưu đệm tóm tắt bản ghi hội thoại và các lần quét danh sách; các tiện ích yêu cầu nhà cung cấp củng cố xử lý giao thức Anthropic, Cursor và OpenCode.

## v0.9.160 - 2026-09-02

- TUI giờ cài runtime Ink đã vá của nó từ một asset phát hành có phiên bản. Các bản dựng production, harness khung hình và các thăm dò tải phân giải gói đã cài trong khi giữ hành vi con trỏ, vùng chọn và kết xuất tùy chỉnh.

- Khởi động desktop giờ hiện các khung ngăn dùng được trước khi việc nạp danh mục và runtime chậm hơn hoàn tất. Các bề mặt Trình duyệt, Terminal, Trình soạn thảo và dock bên khôi phục độc lập, với các thăm dò sẵn sàng tập trung và các dịch vụ host trì hoãn giữ cho khởi động nguội luôn nhanh.

- Browser Use và Computer Use giờ có các module host theo vai trò thay vì các khối nguyên khối phẳng. Các hành động browser dùng chung định tuyến tường minh, vòng đời guest và hợp đồng phản hồi với xử lý hộp chọn tệp và hộp thoại mạnh hơn, còn Computer Use tách các trách nhiệm khám phá, quan sát, đầu vào, phiên, lớp phủ và backend với phạm vi an toàn được mở rộng.

- Các module runtime Office được tổ chức theo vai trò core, design, quality, portable, PDF, COM và benchmark. Bố cục tự do, chọn bố cục theo tham chiếu, cảnh PowerPoint đã soạn và các kiểm tra đảm bảo đã kết xuất cải thiện chất lượng hình ảnh mà không làm yếu đầu ra có thể chỉnh sửa hay ranh giới giao dịch.

- Các phiên Anthropic OAuth giờ học phiên bản CLI tối thiểu mà nhà cung cấp yêu cầu, chỉ lưu các cập nhật nâng lên an toàn, và thử lại yêu cầu bị từ chối một lần mà không ghi đè cấu hình phiên bản tường minh.

## v0.9.159 - 2026-09-01

- Kiểm tra nghiệm thu phát hành Windows giờ kiểm tra bản kiểm kê cài đặt chuẩn 16 mục thay vì số đếm cũ trước khi có điều hướng.

- Computer Use giờ điều phối các lease mục tiêu nền trước, chụp lại sau khi chuyển cửa sổ, xác thực các chuỗi hành động có giới hạn, và hiển thị một lớp phủ người dùng giành quyền. Các đường chụp, bàn phím, nhắm mục tiêu và khôi phục được tách thành các module tập trung với phạm vi host và bridge rộng hơn.

- Browser Use có thêm các sổ đăng ký theo phạm vi phiên và các bề mặt bền vững theo từng cuộc hội thoại. Các chế độ xem trình duyệt, diff và tiện ích có thể vẫn gắn với dock bên của mỗi cuộc hội thoại, trong khi việc đọc tệp cục bộ thay thế đường trình khám phá thư mục trùng lặp đã loại bỏ.

- Thu gọn ngữ cảnh mới giờ mang một bản bàn giao Ghi nhớ có giới hạn, giữ trạng thái tiếp tục của lượt đang hoạt động và phong bì công cụ, và giữ bố cục cache nhà cung cấp ổn định qua thu gọn. Việc nạp ghi nhớ chiếu bản ghi hội thoại đã thu gọn một cách nhất quán thay vì dựa vào đường fast-track đã loại bỏ.

- Việc tạo bản trình bày Office thêm định hướng sáng tạo, ngữ pháp bố cục, luồng hình ảnh ngữ nghĩa, rà soát thẩm mỹ đã kết xuất và điểm chất lượng phát hành để đầu ra bản trình bày đa dạng hơn và phát hiện bố cục yếu sớm hơn.

- Sự xáo trộn của hạ tầng xác minh và phát hành giảm mạnh: khối tool-smoke 3,500 dòng giờ là mười bốn suite `node --test` tập trung dưới `scripts/tool-contracts/` với các khẳng định nguyên văn dễ vỡ được nới thành hợp đồng cụm từ khóa, việc chọn đường dẫn CI có một nguồn duy nhất trong `scripts/release-paths.mjs` cho cả cổng phát hành và lập kế hoạch triển khai, và một bản phát hành bỏ qua việc chạy lại làn critical khi cổng đã xác minh đúng các commit đó.

- Không suite nào còn có thể mục nát trong im lặng: các khối kiểm thử còn lại (provider-toolcall, session-transport, shell-hardening) là các suite theo miền dưới `scripts/`, cổng phát hành giờ thực thi các hợp đồng tool-contract và compaction (recall-fasttrack) trên mọi lần push có cổng, và một đợt quét `suite-health` hàng tuần chạy mọi script `test:*`/`smoke:*` đã đăng ký qua một danh mục opt-out và mở một issue theo dõi khi thất bại.

## v0.9.158 - 2026-08-31

- Trung tâm Tiện ích mở rộng giờ cho Git, Ghi nhớ, Browser Use, Computer Use, Office và giọng nói một luồng cài đặt, tiến trình, bật và tắt nhất quán. Các runtime tùy chọn được chuẩn bị theo yêu cầu, Office có thể cài LibreOffice qua trình quản lý gói của nền tảng, và tắt giọng nói giữ lại các asset đã tải.
- Đóng gói runtime desktop nhỏ hơn và xác định hơn: các payload tính năng tùy chọn nằm ngoài ứng dụng cơ bản, mã runtime được chuẩn bị một lần, các bản triển khai snapshot chịu được chỉnh sửa đồng thời, và CI phát hành dùng chung một bản dựng runtime đa nền tảng với các cổng Git và Computer Use tường minh.
- Studio giữ các bản nháp theo từng mục và làm cho việc chỉnh sửa chi tiết, chọn và tương tác bàn phím bền vững qua điều hướng. Các điều khiển mức dùng ngữ cảnh và đọc chính tả giọng nói cũng báo trạng thái hiện tại nhất quán hơn.
- Tuyến OpenAI OAuth để tắt việc khởi động trước prompt qua WebSocket theo mặc định, tránh một yêu cầu khởi động không cần thiết trừ khi được bật tường minh.
- Terminal-Bench 2.1 công bố toàn bộ so sánh Codex CLI `k=5` với các artifact Harbor thô, xác minh commit nguồn, nguồn gốc chi phí đã khôi phục và việc tạo báo cáo có thể tái lập.

## v0.9.157 - 2026-08-31

- Browser Use có một cách chia host nhỏ hơn, đáng tin cậy hơn qua tab, tải xuống, chặn bắt, quyền, snapshot, báo cáo hộp thoại và vòng đời trang. Việc nhập hồ sơ Chromium giờ gồm giải mã cookie App-Bound v20 ngoại tuyến qua trình nhập gốc đóng gói mà không để lộ bí mật đã giải mã cho renderer hay agent.
- Computer Use được phân rã thành các module chụp, khám phá, nhắm mục tiêu, quan sát, đầu vào và worker có giới hạn. Quyền sở hữu tài nguyên công bằng hơn, trạng thái sau hành động mới hơn, bảo vệ đầu vào chặt hơn và các kịch bản lặp được mở rộng làm cho các phiên gốc và Chromium chạy lâu nhanh hơn và an toàn hơn.
- Ghi nhớ chuyển sang runtime embedding E5 gọn với nạp bù tăng dần mới nhất trước, nén và lưu giữ cache, xếp hạng từ vựng nhận biết tiếng Hàn và thu hồi worker nhàn rỗi. Addon gốc token cũ và đường mô hình cũ nặng hơn bị loại khỏi runtime phát hành.
- Khôi phục phiên nâng nhật ký checkpoint thành ranh giới tiếp tục bền vững, giữ mức dùng của nhà cung cấp, các neo thu gọn, bàn giao truy hồi và phát lại suy nghĩ của Anthropic qua gián đoạn, thử lại và khởi động lại mà không nhân đôi ngữ cảnh.
- Việc soạn Office thêm các kế hoạch bố cục do mô hình soạn, một thư viện thiết kế tái sử dụng, xem trước tài liệu và các nguyên thủy Word, Excel và PowerPoint di động rộng hơn trong khi vẫn giữ các kiểm tra đảm bảo cấu trúc và đã kết xuất.
- Các bề mặt web desktop và di động có thêm Browser Use từ xa, tiếp nhận share-target, thông báo đẩy, chỉnh sửa và xem trước tài liệu phong phú hơn, khôi phục khi khởi động yên tĩnh hơn, và cập nhật cache service worker dễ đoán hơn.
- Tìm kiếm gốc giờ giới hạn các lease kiểm kê rộng và tiếp nhận công bằng các công việc find, glob và grep đồng thời. Tự động hóa phát hành dựng lại tăng dần các asset gốc và giọng nói đã thay đổi, xác minh các sidecar đóng gói, và tái sử dụng các artifact runtime nền tảng không đổi.

## v0.9.156 - 2026-08-29

- Việc soạn Office di động có thêm kết xuất biểu đồ và số đo văn bản, nên nhiều công việc PPTX và XLSX hoàn tất hơn mà không phải bàn giao cho host Office COM.
- Các hợp đồng công cụ Browser Use và Computer Use được sửa đổi cùng với kho cài đặt desktop, xác thực IPC và định dạng công cụ trong bản ghi hội thoại.
- Cuộn ảo của desktop giờ theo các gói upstream, và việc ghim đáy của bản ghi hội thoại dựa vào cơ chế trì hoãn cuộn của chính core.
- Các bản triển khai phát triển có thể chạy từ một snapshot đóng băng của cây làm việc (`update:dev:snapshot`), cho phép một lần cài thành công trong khi các phiên khác vẫn chỉnh sửa kho thay vì thất bại ở kiểm tra dấu vân tay đầu vào.

## v0.9.155 - 2026-08-29

- Nhập slide PPTX, thay hình ảnh và soạn dữ liệu bảng giờ chạy trong engine di động, nên các thao tác đó không còn cần host Office COM.
- Việc soạn Office có thêm các module đóng gói, bố cục, kiểu trang tính và hình slide di động đằng sau quy trình đảm bảo và chất lượng hiện có.
- Theo dõi Goal có thêm xử lý lời nhắc và trích xuất văn bản cho các lượt tiếp tục, và desktop giữ siêu dữ liệu phiên đồng bộ với một ngân sách cache renderer có giới hạn cho trạng thái phiên chưa đọc.

## v0.9.154 - 2026-08-29

- Các phiên Computer Use được thu hồi trên mọi đường thoát thay vì phụ thuộc vào bộ hẹn giờ unref mà một runtime đang rời đi không bao giờ kích hoạt: tắt daemon và worker giải phóng chúng, một phiên đang đóng giải phóng phiên của chính nó, các worker host nhàn rỗi hết hạn theo cùng đồng hồ với các quyền giữ cửa sổ mà chúng nắm, và một kết nối client bị ngắt sẽ hủy đầu vào đang chạy thay vì để nó điều khiển desktop cho đến hết thời gian lệnh. Client cũng thử lại một lần với bridge được công bố lại, nên khởi động lại ứng dụng desktop không còn làm lệnh kế tiếp thất bại ngay.
- Một trang Browser Use bị sập khôi phục ở lệnh kế tiếp thay vì làm nó thất bại. Các ref gắn với tài liệu đã chết bị bỏ cùng nó, nên việc khôi phục không bao giờ có thể trả lại tọa độ từ một trang không còn tồn tại.
- Thu gọn chạy giữa một prompt và yêu cầu tới nhà cung cấp không còn bị treo khi runtime ghi nhớ bị đình trệ: lệnh gọi ghi nhớ recall-fasttrack được giới hạn cho mọi bên gọi, không chỉ đường duy nhất tình cờ gắn thời gian chờ.
- Trình phân tích mục ẩn của Windows Explorer tách đầu ra attrib.exe theo quy tắc đường dẫn Windows trên mọi host, và thăm dò khả năng commit-hook giờ hoạt động qua các phiên bản git bất đồng về việc tên hook không gốc có cần cờ hay không.
- Deploy ngừng dựng lại các runtime nền tảng giống hệt từng byte. Mã nguồn kiểm thử rời cả gói đã xuất bản và khóa cache runtime, nên một thay đổi chỉ ở kiểm thử trúng cache runtime đã chuẩn bị thay vì trả giá bảy phút dựng lại trên Windows. Các suite desktop chạy như các job cổng song song, gồm một nhánh Windows cuối cùng đã chạy Computer Use trong CI, và suite git 240 giây không còn nằm trong lần chạy cục bộ mặc định.

## v0.9.153 - 2026-08-28

- Computer Use trên Windows giờ chạy một vòng quan sát kiểu CUA nhỏ hơn: khả năng truy cập gọn và ảnh chụp màn hình thuần được trả về cùng nhau theo mặc định, trạng thái sau hành động được làm mới ngay lập tức, AX và OCR dự phòng dùng chung một ngân sách phần tử nghiêm ngặt, các bản chụp đen, trắng hoặc không khớp không dùng được không bao giờ phát khung tọa độ, các thay đổi làm mất hiệu lực các khung pixel trước đó, một popup mới cùng tiến trình trở thành mục tiêu xác minh xác định, các trường văn bản Electron do ứng dụng sở hữu dùng cách chèn nền gốc của renderer, việc khôi phục nêu tên một nấc leo thang kế tiếp, và các phím kết thúc phiên nguy hiểm, payload shell, hoặc việc khởi chạy shell/script-host bị chặn ở ranh giới host. Một dashboard Windows 23 kịch bản giờ bao phủ các đường gốc, Electron, Chrome, OCR tiếng Hàn, màn hình phụ, trạng thái cũ, focus, popup, an toàn và dọn dẹp.
- Các quan sát và lượt của Computer Use nhanh hơn mà không làm yếu ranh giới đầu vào: các snapshot chuyển tiếp/khung Win32 nhẹ, chụp đúng cửa sổ, khả năng truy cập Chromium hiện đại có giới hạn, thăm dò khởi chạy thích ứng, bảo vệ tài nguyên chụp, và khôi phục focus/con trỏ đã xác minh thay thế việc liệt kê toàn bộ ứng dụng lặp lại và các phương án dự phòng không giới hạn. Việc gõ nguyên văn nhắm vào phần tử có thể focus và gõ trong một hành động, và OCR có giới hạn có thể được đưa vào lần chụp bắt buộc sau hành động. Ma trận cuối 23 kịch bản × 10 host nguồn đạt 230/230 lần vượt ngữ nghĩa và giảm độ trễ kịch bản p50/p95 cơ sở 90.55%/94.01%; một ma trận stress riêng với mục tiêu dày đặc/thu nhỏ/cũ vượt 40/40. Toàn bộ 30 lần chụp lại thừa sau hành động đã bị loại bỏ, và số lệnh gọi giảm 36.84% trong năm quy trình hành động có thể gộp lô. Việc gộp lô thay đổi tùy ý vẫn chưa được hỗ trợ.
- Computer Use giờ cung cấp một hợp đồng 15 hành động nghiêm ngặt thay vì 28 hành động chồng chéo hoặc một schema trường tùy chọn phẳng. Quan sát/tìm kiếm/thu phóng dùng `capture`, vòng đời cửa sổ và clipboard dùng các trường thao tác, và một đối tượng `capture_after` dùng chung cấu hình việc xác minh tự động. Hướng dẫn theo tham chiếu yêu cầu các mục tiêu chính xác mới, ưu tiên các phần tử ngữ nghĩa, và giữ Browser Use tách biệt. Schema cuối là 2,644 token ước tính trước các phần mở rộng frontier; hợp đồng frontier trước khi loại bỏ vượt 36/36 kịch bản mô hình ở lần gọi đầu. Hợp đồng điều phối trực tiếp hiện tại là 3,210 token ước tính và 14,485 byte đường truyền. `diagnose` chỉ đọc báo mức sẵn sàng OCR/UIA của Windows mà không dùng pixel màn hình; `sequence` có giới hạn dừng khi thất bại hoặc chuyển mục tiêu và trả về một trạng thái mới cuối cùng; số lượng lệnh gọi nghiêm ngặt ngăn các thay đổi chéo mục tiêu song song cả trong hướng dẫn mô hình lẫn trước khi runtime điều phối háo hức. Các lệnh gọi `computer` thừa trong cùng lượt không được thực thi và nhận một lỗi khôi phục trạng thái mới. Chọn bằng ngôn ngữ tự nhiên vượt 4/4 chuỗi focus an toàn và 4/4 ranh giới chuyển tiếp. Trong 10 lần lặp, một lượt tiếp tục hai hành động dùng ít hơn 50% lệnh gọi và lần chụp hướng tới mô hình, với độ trễ p50/p95 giảm 12.34%/32.31%. Các lời nhắc xác nhận Computer Use và phê duyệt giao dịch Office hướng tới mô hình đã bị loại bỏ; các hành động do người dùng yêu cầu giờ thực thi trực tiếp trong khi các mẫu phím, payload và script-host bị chặn vẫn là lỗi cứng. Mức dùng nhà cung cấp đo được là 5,150 token đầu vào và 4,026 ms p50 mỗi lệnh gọi mô hình. Một schema sau quan sát 12 hành động giảm đầu vào 18.16% ở độ chính xác 27/27 nhưng bị loại vì các giá trị ngoại lai độ trễ lặp lại và thay đổi schema giữa vòng sẽ phá vỡ hợp đồng cache tiền tố nhà cung cấp bất biến. Các hành động ngữ nghĩa có chuyển tiếp cửa sổ chính xác xác định giờ báo xác minh đã xác nhận. Không còn phương án dự phòng dạng lệnh gọi cũ. Sau một lần triển khai phát triển, việc xác thực ứng dụng đã cài xác nhận rằng `click(ref)` bên trái dùng kích hoạt ngữ nghĩa và một lần khởi chạy liên kết tệp gốc trả về mục tiêu đã chọn của nó cùng trạng thái mới; các dấu và tọa độ vẫn là các thao tác con trỏ tường minh.
- Browser Use có thể nhập mật khẩu, cookie và lịch sử Chromium, chỉ gợi ý các tài khoản đã che cho nguồn HTTPS hiện tại, và điền một biểu mẫu đăng nhập đã chọn trong một thế giới CDP cô lập mà không để lộ mật khẩu đã lưu cho renderer, agent, chẩn đoán hay nhật ký. Tiện ích giờ mặc định ở tab bên phải đầu tiên, chuyển vị trí mặc định cũ mà không đặt lại các bố cục tùy chỉnh, và bao gồm điểm vào Browser.
- FastDirect giờ lấy dấu vân tay, chuẩn bị, sao lưu và khôi phục nguyên tử các sidecar gốc của trình nhập trình duyệt cùng với `runtime.asar`, nên các bản cập nhật phát triển gia tăng không thể để ứng dụng đã cài thiếu trình nhập.
- Mức dùng ngữ cảnh của phiên giờ ghi một snapshot chuẩn sau thu gọn, tồn tại qua lưu trữ và khởi động lại cho đến khi lượt kế tiếp làm nó mất hiệu lực. Trạng thái Goal và khôi phục thu gọn nhất quán qua các dịch vụ được khởi động lại thay vì vẽ lại mức dùng token cũ hoặc mất công việc có thể tiếp tục.
- Việc tạo Office giờ dùng chung một mô hình nội dung ngữ nghĩa, các kiểm tra đảm bảo cấu trúc và đã kết xuất, rà soát prompt-injection, các cổng danh sách kiểm và quy trình trau chuốt trên Word, Excel và PowerPoint. Các điều khiển trang/chế độ xem của bảng tính, chọn theo sức chứa mẫu, lưu dữ liệu biểu đồ gốc và xác minh lưu rồi mở lại trực tiếp củng cố các tài liệu chất lượng phát hành.

## v0.9.152 - 2026-08-27

- Chế độ Goal giờ có thể mang một mục tiêu chạy dài xuyên các lượt với điều kiện hoàn thành bền vững, điều khiển tạm dừng và tiếp tục, giới hạn thời gian, tự động tiếp tục, công cụ quản lý hướng tới mô hình, và một đảo trạng thái Desktop theo phạm vi phiên.
- Browser Use và Computer Use trên Windows có sẵn dưới dạng các khả năng tích hợp tùy chọn bật. Browser Use có thể kiểm tra và vận hành các trang trong ứng dụng hoặc ở nền, còn Computer Use kết hợp UI Automation, ảnh chụp màn hình, bàn phím, con trỏ, cuộn và các hành động cửa sổ với đầu vào nhận biết DPI và các bảo vệ an toàn.
- Khôi phục nhà cung cấp giờ giữ thứ tự ban đầu của suy luận, văn bản và lệnh gọi công cụ trên các luồng Anthropic, Gemini, OpenAI và tương thích, kể cả thử lại, lượt bị đình trệ, phiên đã lưu, chiếu từ xa và thu gọn.
- Thu gọn bắt đầu một kỷ nguyên cache đọc mới sau khi nó thay đổi bản ghi hội thoại, và các phiên hiện có đồng bộ các công cụ runtime mới có sẵn ở ranh giới lượt thay vì giữ một danh mục công cụ cũ.
- Điều hướng desktop và di động gọn gàng và dễ đoán hơn: các lần khởi chạy lại trên di động bắt đầu từ một Tác vụ mới trong khi kết nối lại giữ các ngăn hiện tại, thao tác vuốt ngăn hoạt động trên nội dung phong phú và lớp phủ, và các trang bên, tiện ích mở rộng, Markdown, nhãn trạng thái và các hành động cuối dòng dùng chung bố cục đáp ứng chặt chẽ hơn.

## v0.9.151 - 2026-08-26

- Chỉnh sửa một liên kết tượng trưng giờ thay đổi tệp mà nó trỏ tới thay vì bị từ chối: patch và edit đi theo liên kết qua mọi engine, ghi nguyên tử bên cạnh đích thực, và để nguyên chính liên kết.
- Các lần chạy headless và benchmark không còn để lại cơ sở dữ liệu và tiến trình tạm. Mỗi lần chạy có một gốc runtime cô lập, tắt máy chờ daemon phiên thay vì báo thành công trước nó, và các cụm mồ côi được quét dọn khi thoát.
- Thu gọn hội thoại giữ mọi thứ cần giữ. Thu gọn tự động, thủ công và đã xóa dùng chung một đường, bản tóm tắt đã lưu đứng đầu với toàn bộ lịch sử thô phía sau, và các lượt gần nhất được giữ nguyên văn thay vì bị cắt bởi giới hạn hàng hoặc kích thước.
- Thăm dò đọc tệp gốc trước khi quyết định cách phân tích, đếm hay tóm tắt nó, nên một phỏng đoán về định dạng không còn dẫn dắt câu trả lời.
- Trau chuốt desktop: hình ảnh đính kèm mở trong trình xem của hệ thống, các hàng hạn mức của bảng mức dùng đọc theo thứ tự tự nhiên, và các bảng ngữ cảnh và route mất các khung và viền focus còn sót lại.
- Kết quả Terminal-Bench 2.1 được công bố lại từ một lần chạy `k=5` của cả 89 tác vụ, với các artifact xác minh thô của mọi lần chạy đã công bố được commit cùng harness và các script chỉ số.

## v0.9.150 - 2026-08-25

- Kết quả công cụ dễ quét và trung thực về kích thước: đầu ra tìm kiếm và các lần read nhiều tệp giữ trong một ngân sách cố định thay vì làm ngập câu trả lời bằng hàng nghìn dòng, và một đường dẫn đơn giản là không tồn tại — hoặc một kết luận trạng thái kho thông thường — trả về như câu trả lời thay vì một lỗi đẩy trợ lý vào khôi phục.
- Các phiên không còn mang dấu vân tay nhà cung cấp cũ qua khởi động lại, và một tin nhắn mới đánh thức ngay một lượt đang chờ tác vụ nền, nên một câu trả lời hạ cánh thay vì nằm sau lần chờ.
- Chọn văn bản trong terminal khôi phục từ một lần kéo mà nút được thả ngoài cửa sổ, và một vùng chọn kéo qua mép trên hoặc dưới tuân theo hành vi đầu dòng và cuối dòng thông thường thay vì đứng yên ở cột cuối mà con trỏ giữ.
- Đọc chính tả bằng giọng nói hỏi xác nhận trước khi cài runtime của nó, thẻ công cụ và khung diff thẳng hàng theo giao diện chung, và mười ngôn ngữ giao diện được làm mới.

## v0.9.149 - 2026-08-24

- Các phiên OpenAI OAuth giờ nói theo dạng đường truyền của client tham chiếu theo mặc định: danh tính cài đặt và luồng ổn định, dạng yêu cầu nhẹ hơn trên các mô hình hiện tại, và xử lý đúng chuẩn nhà cung cấp một socket chạm giới hạn tuổi thọ giữa phiên.
- Khởi động phiên chỉ dành kết nối đã khởi động trước cho lượt đầu khi prompt nó đã khởi động vẫn khớp, nên một lượt có môi trường hoặc bề mặt công cụ đã thay đổi bắt đầu sạch thay vì gửi lại cả yêu cầu.
- Danh sách thư mục trả về một trang đầu có kích thước phù hợp để quét thay vì một bản đổ, và tra cứu cấu trúc mã chỉ lấy toàn bộ nội dung ký hiệu khi cần đúng bản triển khai.

## v0.9.148 - 2026-08-24

- Các cuộc hội thoại desktop và di động giữ bản nháp, lịch sử, hành vi theo dõi, cử chỉ ngăn và trạng thái từ xa đáng tin cậy hơn trong khi giảm lượng truyền relay và chi phí triển khai renderer.
- Các phiên agent khôi phục luồng nhà cung cấp, thu gọn, trạng thái worker và kết quả công cụ nhất quán hơn, với kết quả xung đột Git và môi trường rõ ràng hơn và đo từ xa tìm kiếm chính xác hơn.
- Đầu vào giọng nói có thêm đường phát hành runtime đa nền tảng đã xác minh, trong khi truy xuất ghi nhớ, xử lý tiến trình gốc và chuẩn bị runtime đóng gói được củng cố.
- Tự động hóa phát hành, triển khai FastDirect và báo cáo benchmark giờ tái sử dụng các artifact không đổi và so sánh các lệnh gọi mô hình, chi phí và ngữ cảnh cuối với cách tính đúng chuẩn nhà cung cấp.

## v0.9.147 - 2026-08-21

- Các phiên OpenAI dài giờ giữ nguyên chuỗi phản hồi và ghim trạng thái lượt qua kết nối lại, sắp xếp lại mục và thu gọn, nên cache tiền tố của nhà cung cấp sống sót qua một phiên thay vì khởi động lại giữa tác vụ.
- Khởi động phiên khởi động trước tiền tố nhà cung cấp và tách chi tiết môi trường khỏi tiền tố hướng dẫn dùng chung, cắt giảm khởi động nguội và việc tải lên lặp lại ngữ cảnh giống hệt.
- Các quy tắc dùng công cụ đọc ngắn hơn với cùng các đảm bảo: các mệnh đề định tuyến giờ biến mất cùng các công cụ mà chúng nêu tên, và kết quả shell được phân loại theo trình chạy đã tạo ra chúng.
- Thẻ công cụ và tóm tắt kết quả trên desktop được bản địa hóa, và đồng hồ ngữ cảnh báo ước tính sau thu gọn thay vì tiền tố đã bỏ.
- Các lần chạy benchmark có thêm preset route nhanh và một bộ điều hợp tham chiếu grok CLI, nên các con số tham chiếu đến từ cùng các container và bộ xác minh.

## v0.9.146 - 2026-08-21

- Các cuộc hội thoại web di động giờ giữ ổn định cuộn cảm ứng, đo Markdown đang phát, vuốt tab, điều khiển ô soạn thảo gọn và lớp phủ đáp ứng qua các cử chỉ gốc, xoay màn hình và bố cục màn hình nhỏ.
- Các phiên có thể mang cả một cuộc hội thoại vào mô hình đang chọn khi nó vừa ranh giới ngữ cảnh của mô hình đó, trong khi mức dùng ngữ cảnh và chi tiết route kế thừa vẫn tường minh.
- Các nhóm công cụ trong bản ghi hội thoại giữ nguyên các lệnh gọi, đối số, đầu ra và trạng thái hoàn thành gốc để kiểm tra chi tiết, với bản xem trước hình ảnh được bản địa hóa và cách trình bày hoạt động rõ ràng hơn.

## v0.9.145 - 2026-08-21

- Các phiên web di động giờ giữ ổn định tỷ lệ viewport gốc, khôi phục ghép nối, chiếu trạng thái từ xa và cuộn bản ghi hội thoại qua cử chỉ chạm, đo hàng khi phát, khôi phục ứng dụng và kết nối chậm.
- Các ngăn desktop, làm mới quản lý mã nguồn, hoạt động công cụ, bề mặt lệnh và trạng thái phiên khôi phục nhất quán hơn trong khi giữ bố cục đáp ứng và phản hồi tải hoặc gián đoạn rõ ràng hơn.
- Định tuyến công cụ agent giờ áp dụng các bảo vệ đối số chặt hơn, chính sách thay đổi Git, xử lý tiền tố nhà cung cấp, chiếu bằng chứng và khôi phục đầu ra shell trên runtime dùng chung và TUI.
- Các công cụ phát hành, benchmark, bản địa hóa và chẩn đoán giờ xác thực hợp đồng của chúng với phạm vi kiểm thử hồi quy rộng hơn và các báo cáo runtime gọn hơn.

## v0.9.144 - 2026-08-21

- Tương tác desktop giờ theo focus bàn phím và con trỏ đáng tin cậy hơn, cải thiện vuốt ngăn trên di động và cách trình bày bản ghi hội thoại/trạng thái, và báo trạng thái tác vụ shell nền với hành vi khôi phục an toàn hơn.
- Các ngăn Git diff hiện trạng thái tải của chính chúng ngay lập tức, gộp các lần làm mới chồng lấn, và kết xuất văn bản kho mà không gọi các lệnh diff hoặc textconv ngoài đã cấu hình.
- Solo giờ là quy trình mặc định, các quy tắc dùng công cụ giữ bằng chứng trong khi gộp lô công việc chặt hơn, và các cửa sổ read/grep có giới hạn giảm ngữ cảnh không cần thiết mà không che phân trang.

## v0.9.143 - 2026-08-20

- Thực thi phiên giờ dùng chung một worker runtime có giám sát thay vì một nhóm phân mảnh tiến trình. Các agent nền ở trong cùng tiến trình, việc chờ nhà cung cấp nhường khe cho phép CPU cục bộ của chúng, và các giới hạn sinh tiến trình toàn máy cùng khôi phục sức khỏe runtime vẫn được thực thi.
- Phê duyệt thiết bị từ xa chỉ xuất hiện khi Cài đặt → Kết nối đang mở, khôi phục các yêu cầu đang chờ khi bảng đó mở, và chỉ hoàn tất sau khi trình duyệt chứng minh kết nối E2EE đã xác thực của nó.

## v0.9.142 - 2026-08-20

- Đóng gói desktop Linux xác thực kiến trúc đích trong thư mục prebuild ABI mà `node-pty` thực sự nạp, trong khi các gói Windows và macOS đã biên dịch giữ đường xác thực `build/Release` của chúng.

- Các ứng dụng web đã cài tiếp tục một phê duyệt desktop đang chờ qua các lần tải lại, trong khi desktop thay thế các lời nhắc cũ, làm chúng hết hạn cùng yêu cầu relay, và chỉ chấp nhận mỗi quyết định sau khi dịch vụ xác nhận.
- FastDirect tái sử dụng các đích dựng mới, một cache renderer production bền vững, đầu ra runtime đã chuẩn bị và một mẫu vỏ ASAR đã giải nén. Các bản triển khai relay trực tiếp lấy dấu vân tay độc lập các thay đổi renderer/máy chủ và chỉ tải lên các delta renderer đã xác minh trước khi hoán đổi VPS nguyên tử.
- Mã nội dòng theo phông chữ và kích thước của văn xuôi xung quanh, chỉ để màu làm điểm phân biệt nội dòng duy nhất trong khi mã có rào vẫn là monospace.

## v0.9.141 - 2026-08-20

- Việc tạo tác vụ trên desktop hoạt động dưới Electron 41 và Node 24: bộ định tuyến shard agent giờ sao chép các export ESM bất biến của trình quản lý phiên vào một facade có thể ghi trước khi cài các ghi đè phiên từ xa của nó.

## v0.9.140 - 2026-08-20

- Xóa trong Studio có hiệu lực ngay lần nhấp đầu: một lần chạy đã xong giải phóng khe lưới ngay khi asset của nó được lập chỉ mục, nên xóa asset đó không còn làm sống lại khe như một ô "generating" ma. Thư viện không còn bị giới hạn 2,000 mục — một asset chỉ rời kho qua một lệnh xóa tường minh — và một lần chạy thất bại, bắt đầu mà không có job, hoặc mất snapshot runtime giờ báo điều đó thay vì quay vòng im lặng.
- Bộ chuyển tab di động hiển thị như một lưới thẻ và chỉ có ô lọc khi danh sách đủ dài để cần, trong khi chrome điện thoại trình bày lại các đĩa ô soạn thảo, đảo trạng thái và các bảng theo tỷ lệ cảm ứng và đưa các điều khiển chỉ hiện khi di chuột vào tầm với.
- Một ứng dụng web đã cài có thể tự ghép nối: nó mở một URL vào định tuyến theo thiết bị, xin desktop đó phê duyệt đằng sau một mã hai chữ số hiển thị trên cả hai màn hình, và nhận tài liệu ghép nối được niêm phong theo khóa dùng một lần của chính nó. Các trình duyệt đã ghép nối giờ đăng ký các làn đẩy mà chúng đọc, nên một điện thoại đã kết nối không còn phải trả giá cho lưu lượng terminal, trình soạn thảo và tệp mà nó không bao giờ hiển thị.
- Máy chủ tìm kiếm code-graph phục vụ các client pipe dùng chung bằng hàng đợi phản hồi theo từng kết nối và id yêu cầu theo phạm vi client, và tự thoát sau một khoảng nhàn rỗi để một chủ bị buộc dừng không còn để lại các máy chủ đã khởi động.
- Các lệnh gọi công cụ sống sót qua nhiễu đối số của nhà cung cấp: một đường dẫn gốc tùy chọn bị bỏ sót phân giải về Dự án hiện tại thay vì làm lệnh gọi thất bại, đối số task được thu hẹp theo hành động đã chọn, và đầu ra git giữ khung tiến trình cuối cùng và dòng fatal ở cuối thay vì chôn lý do dưới các khung vẽ lại.
- Renderer nạp một danh mục ngôn ngữ giao diện thay vì mười một, chốt ngôn ngữ trước khi module ứng dụng đầu tiên được đánh giá, và tải trước một chunk bề mặt khi chọn; /inherit đưa một cuộc hội thoại hiện có vào một phiên mới trên route đang chọn.
- Ghi công bên thứ ba chỉ do LICENSES và NOTICE đảm nhiệm.

## v0.9.139 - 2026-08-20

- Antigravity OAuth xuất hiện như một nhà cung cấp: một lần đăng nhập Google mở ra Gemini 3.x và Claude qua cổng Cloud Code Assist, với đăng nhập, làm mới token và failover endpoint theo dạng nhà cung cấp OAuth hiện có.
- Agent giờ có đúng hai trạng thái, một mô hình được ghim hoặc tắt, và Tìm kiếm web phân giải Mô hình Main khi route của nó để trống.
- Các trình duyệt đã ghép nối tiếp cận bề mặt thao tác desktop — hướng dẫn dự án, duyệt thư mục và địa điểm, và hợp đồng git — qua một module xác thực đối số dùng chung, trong khi trạng thái phiên relay đi dưới dạng các delta gọn theo phạm vi client bên trong khung E2EE nhị phân.
- Ứng dụng web giờ phát hành các asset brotli và gzip nén sẵn, giữ lại các lần khởi động trước nền và phông chữ trên kết nối có tính phí hoặc chậm, đổi kích thước ảnh đính kèm và âm thanh đọc chính tả trước khi tải lên, bỏ hiệu ứng làm mờ trực tiếp của đảo trạng thái đã ghim trên điện thoại, và vẽ màu nhấn thương hiệu bằng xanh Google.
- Việc chuẩn bị runtime Windows và đóng gói asar sống sót qua các script vòng đời của kho và các khóa tệp tạm thời của phần mềm diệt virus, và dòng trạng thái TUI tính số shell đang chạy trực tiếp trên đường tức thời.

## v0.9.138 - 2026-08-19

- Các phiên web từ xa giờ dùng đăng ký theo phạm vi client, khung E2EE nhị phân, các delta trạng thái/danh mục gọn, gộp lô terminal và các thăm dò độ trễ vẽ, giảm lượng truyền trong khi vẫn giữ khôi phục trực tiếp trên kết nối chậm.
- Cuộn bản ghi hội thoại web và đầu vào ô soạn thảo vẫn ổn định về mặt thị giác trong các snapshot từ xa đồng thời, chuyển phiên và kết xuất trên di động.
- Ngữ cảnh runtime, khôi phục yêu cầu nhà cung cấp, thông báo tác vụ nền và khôi phục hoàn tất được củng cố qua các phiên chạy dài.

## v0.9.137 - 2026-08-19

- Khôi phục kết nối lại từ xa giờ làm mới các danh mục phiên và các làn bản ghi hội thoại đã gắn, và nút cập nhật đứng đầu nhóm nút trên thanh tiêu đề.

## v0.9.136 - 2026-08-19

- Hạ tầng nhắn tin Discord/Telegram và phiên kênh đã loại bỏ được gỡ bỏ, trong khi các thanh hệ thống trên di động vẫn luôn màu đen.

## v0.9.135 - 2026-08-18

- Desktop giờ giữ bố cục ngăn, trạng thái thanh bên, hình học bảng và bản nháp ô soạn thảo qua các lần tải lại và khởi động lại FastDirect, với phạm vi kiểm thử hồi quy renderer mở rộng.
- Thực thi shell giờ củng cố việc làm sạch môi trường, chờ sẵn sàng, khôi phục hoàn tất nền, xử lý tiến trình gốc và định tuyến công cụ qua các phiên tương tác và headless.
- Các bản phát hành Linux của native spawn được liên kết tĩnh, tìm kiếm graph và báo cáo recall được củng cố, và định tuyến Terminal Bench cùng công cụ báo cáo được cập nhật.

## v0.9.134 - 2026-08-17

- Desktop giờ phát hành dấu thương hiệu đã chọn, một trình soạn thảo route mô hình hợp nhất với tham số mô hình và thứ tự danh sách được lưu, và giải nén node-pty bên cạnh daemon đóng gói.
- Nén phiên bị khóa cứng theo chủ sở hữu: các phiên agent giữ ngữ nghĩa, các phiên người dùng dùng recall-fasttrack. Cài đặt không còn liệt kê Bộ nhớ cốt lõi (chúng nằm trên dự án), và bản kiểm kê nghiệm thu Windows khớp theo.

- Các tích hợp nhà cung cấp và công cụ giờ gồm vòng đời OAuth và khôi phục token trên Anthropic, Cursor, Grok và OpenAI, chuẩn hóa schema công cụ riêng của Grok, và việc tản đường dẫn/mẫu của tìm kiếm và grep được phân rã.
- Điều phối phiên và quy trình TUI giờ thực thi phạm vi theo phiên chủ sở hữu, giữ các thẻ bàn giao đã hoàn tất và hoàn tất nền qua các lần khôi phục, giữ các prompt đã đưa ra ngoài trong hàng đợi, và phân loại kết quả giữa lỗi lệnh, lỗi công cụ và các lần trượt vô hại.
- Điều hướng không gian làm việc desktop giờ giữ tiêu đề phiên của ngăn trong khi kéo thả, thêm các lần thử lại khôi phục không gian làm việc khi khởi động nguội để ngăn mất tab, và cập nhật các bảng hướng dẫn làm quen và cấu hình khả năng.

## v0.9.133 - 2026-08-16

- Chiếu bằng chứng chỉ-nhà-cung-cấp giờ đặt bí danh cho các đường dẫn tệp có kiểu lặp lại trong các kỷ nguyên thay đổi, giữ nguyên phong bì công cụ chính xác và các đường dẫn có thể dựng lại trong khi giảm ngữ cảnh tích lũy trong các phiên dài.
- Thực thi Git giờ dùng chung một chính sách thay đổi qua điều phối và chiếu bằng chứng, tuần tự hóa các lần ghi toàn kho với các chỉnh sửa tệp, dùng các tiến trình gốc do cây sở hữu, và làm các khóa trong hàng đợi có thể hủy.

## v0.9.132 - 2026-08-16

- Thực thi công cụ giờ hiển thị đầy đủ trạng thái thoát của shell, thêm một bề mặt Git chuyên dụng, củng cố việc tạo patch nguyên tử và chẩn đoán, và cải thiện tính toàn vẹn của tìm kiếm, liệt kê, code-graph và graph gốc dưới tải đồng thời.
- Thu gọn phiên, khôi phục nhà cung cấp/hình ảnh, theo dõi bằng chứng, sức khỏe shard và dọn dẹp runtime Lead giờ giữ trạng thái qua các lỗi mà không che các worker suy giảm hoặc kích hoạt công việc dự phòng không cần thiết.
- Định tuyến desktop, hoạt động agent, trạng thái ngăn đã khôi phục và kết xuất Markdown đang phát giờ vẫn phản hồi nhanh và nhất quán về mặt thị giác qua các cuộc hội thoại trực tiếp và đã tiếp tục.

## v0.9.131 - 2026-08-14

- Các cổng phát hành giờ chạy tự động với việc chọn đường dẫn gia tăng, các runtime nền tảng desktop được chuẩn bị trước khi đóng gói, các bản dựng graph gốc dùng một hồ sơ nhanh hơn có thể tái lập, và triển khai web/relay production gồm khôi phục nguyên tử cùng xác minh hash và sức khỏe.
- Các làn phát hành desktop giờ đóng gói ngay khi runtime tương ứng sẵn sàng, các cache trình biên dịch graph được cô lập giữa các bản dựng tái lập, các lần cài relay được ghim theo lockfile, và thời gian phát hành cảnh báo khi hồi quy 10%.
- Dọn dẹp agent không còn nhầm các phép chiếu nhóm Lead là worker con, nên việc hủy một runtime khác không thể đóng cuộc hội thoại desktop đang hoạt động hay bỏ một tin nhắn tiếp theo đã được chấp nhận.

## v0.9.130 - 2026-08-14

- Khôi phục nhà cung cấp và phiên giờ phân loại các lỗi luồng tạm thời nhất quán, thử lại các lượt bị từ chối vì hình ảnh mà không mất ý định của người dùng, và giữ trạng thái gián đoạn, tóm tắt và kết quả cuối qua các đường truyền Gemini và OpenAI.
- Lỗi công cụ được lưu mà không bị nhiễm dấu vết kiểm thử, chính sách shell tránh dương tính giả với script có dấu nháy, và các đường tìm kiếm/đọc/liệt kê/stat gốc dùng chung công việc có thể hủy trong khi giữ vô hiệu hóa watcher mới và hành vi grep/glob tệp chính xác dưới tải.
- Studio, mức dùng, hoạt động agent, bố cục ngăn, bản địa hóa và cách trình bày thẻ worker trên desktop giờ vẫn đồng bộ qua các phiên đã khôi phục và trực tiếp.

## v0.9.129 - 2026-08-14

- Exec headless giờ chạy một bề mặt solo thực sự theo mặc định: các công cụ tìm kiếm web và ghi nhớ vẫn tắt trừ khi --web-search / --memory bật lại, các tiến trình con của shell thừa hưởng một proxy không ra ngoài được thực thi (loopback vẫn truy cập được), và dòng môi trường của phiên nêu network=offline để mô hình không bao giờ thử truy cập web.

## v0.9.128 - 2026-08-14

- Các công cụ thăm dò giờ kết thúc ở vòng tìm kiếm: grep dùng ngân sách đầu ra cho các khối nguồn đã xếp hạng (kết quả khớp nhánh hiếm trước), find bỏ các kết quả mờ chỉ là nhiễu, và các outline ký hiệu code_graph lọc trước khi giới hạn và tôn trọng yêu cầu nội dung.
- Hướng dẫn agent gộp một lệnh gọi định tuyến tốt nhất cho mỗi ẩn số thay vì tản nhiều công cụ theo phỏng đoán, cắt giảm một phần ba mức dùng token của benchmark mà không đổi tỷ lệ vượt.
- Củng cố khôi phục phiên và độ bền runtime qua tìm kiếm gốc, hợp đồng shell và công cụ read/list.

## v0.9.127 - 2026-08-14

- Các tệp nhị phân gốc giờ có một nơi chuẩn duy nhất trong GitHub Releases: npm chỉ phát hành CLI, trong khi các lần chạy CLI xác minh và lưu đệm asset theo yêu cầu và các bản dựng Desktop nhúng cùng các asset nền tảng đã xác minh.

## v0.9.126 - 2026-08-14

- Tìm kiếm gốc giờ xử lý toàn bộ hợp đồng grep/find nội bộ, giữ các lỗi khôi phục regex, và chồng lấn việc khởi động trước tìm kiếm lượt đầu và code-graph.

## v0.9.125 - 2026-08-13

- Thực thi shell và tác vụ nền giờ dùng một trình quản lý tiến trình gốc được ghim hash trên Windows, Linux và macOS, không còn phương án dự phòng môi trường, bản dựng cục bộ, sổ đăng ký tệp, shell chờ hay tiến trình Node.
- Các đường tìm kiếm, patch, tải xuống, media, recall, webhook và phiên gốc giờ thực thi tài nguyên có giới hạn, quyền sở hữu chặt hơn, và các kiểm tra truyền tải và chuỗi cung ứng phát hành được củng cố.
- Việc giải nén runtime ghi nhớ giờ chấp nhận các liên kết trong kho lưu trữ đã xác minh trong khi vẫn từ chối duyệt ngược, liên kết ngoài và các mục tar đặc biệt.
- Hành vi dự án, terminal, cập nhật, ghép nối từ xa, relay và ngăn trên desktop giờ gồm các bản sửa bảo mật, khôi phục và bố cục đáp ứng đã hợp nhất.

## v0.9.124 - 2026-08-12

- Hoạt động agent trên desktop giờ nhóm mọi phiên đang hoạt động độc lập với tab đang focus, trong khi các ngăn phiên đã khôi phục khởi động trước đúng cách và các phiên hiện có nhận đầu vào tiếp theo mà không chờ host xác nhận.
- Truyền tải phiên desktop và daemon giờ sống sót qua các race khởi động, phiên điều khiển cũ, mất socket tạm thời và khôi phục luồng tại chỗ trong khi giữ quyền sở hữu từ xa toàn cục qua các lần đổi focus phiên.
- Tùy chọn commit Git giờ tách ví dụ hiển thị khỏi hướng dẫn AI, tuần tự hóa các lần lưu chồng lấn, và xác thực rồi chỉnh đầu ra Conventional Commit trước khi chấp nhận nó.
- Ghi nhớ cốt lõi giờ phản chiếu ngữ cảnh được tuyển chọn và được tạo vào một tệp nguyên tử có bảo vệ bản sửa đổi để các phiên có thể nạp ghi nhớ theo phạm vi mà không khởi động nguội runtime ghi nhớ, với các thay đổi làm mới bản phản chiếu.
- Neo bản ghi hội thoại TUI và xử lý vùng chọn Escape tránh các cú nhảy thị giác và khôi phục hàng đợi ngoài ý muốn, trong khi dự phòng từ chối của Terminal-Bench theo lý do chấm dứt của runtime ngay cả sau lời dẫn được phát.

## v0.9.123 - 2026-08-12

- Thiết lập nhà cung cấp trên desktop giờ khôi phục các phiên điều khiển cũ mà không để lộ các lỗi truyền tải thô, và lịch sử prompt chỉ hoạt động từ một bản nháp trống.
- Tìm kiếm đường dẫn tránh các lần quét toàn cây nguội, gộp các lần khởi động trước của watcher, và siết chặt thời hạn tìm kiếm gốc, đồng thời hàng loạt và ảnh chụp tiến trình.
- Hướng dẫn thời gian chờ shell bất đồng bộ giờ phân biệt công việc nền không giới hạn với các thời hạn buộc dừng tường minh.

## v0.9.122 - 2026-08-11

- Các quy tắc định tuyến công cụ giờ tập trung hóa quy ước đường dẫn, bỏ hướng dẫn gộp lô trùng lặp, và chỉ yêu cầu kiểm tra chỉ-đọc khi bằng chứng đang gặp rủi ro.
- Kiểm tra trước benchmark Anthropic giờ phân giải đúng các import nhà cung cấp từ các snapshot harness tạm cô lập.

## v0.9.121 - 2026-08-11

- Các quy tắc thực thi công cụ và chẩn đoán shell giờ phân biệt các lần trượt đường dẫn có kết luận, tin cậy các phong bì đã xác minh, giữ các kiểm tra giá trị trong cùng lượt, và nêu các sự kiện command-not-found từ stderr.
- Ảo hóa bản ghi hội thoại desktop giờ ghim các đầu mút chọn văn bản gốc trong khi tự cuộn khi kéo, còn các trình khởi chạy tiện ích căn biểu tượng và chữ trong các hàng có kích thước theo nội dung.

## v0.9.120 - 2026-08-11

- Các tác vụ shell nền giờ giữ phiên chủ sở hữu và daemon của chúng sau khi mọi chế độ xem tách ra, nên việc loại bỏ khi nhàn rỗi không thể hủy tác vụ trước khi hoàn tất của nó được giao.

## v0.9.119 - 2026-08-11

- Các bản dựng tái lập Native Graph và Token giờ chạy song song trên các runner độc lập, trong khi các lần tải lên DMG và ZIP macOS Intel chồng lấn và bỏ nhanh các lần truyền bị đình trệ.
- Điều hướng dự án trên desktop, các bề mặt tiện ích, focus bản ghi hội thoại và hành vi ảo hóa đã vendor được tinh chỉnh cùng với kiểu thực thi công cụ chặt hơn và tái sử dụng tiến trình hệ thống tệp.
- Xử lý tệp đính kèm Discord và Telegram giữ việc giao media có giới hạn và xác thực trực tiếp hành vi tải lên Telegram.

## v0.9.118 - 2026-08-11

- Desktop hợp nhất Agent, Tìm kiếm và Quản lý mã nguồn trong dock tiện ích, giữ Tiện ích được chọn trong khi khởi chạy công cụ, và căn cách xử lý cảnh báo so với lỗi trên các thẻ công cụ đã khôi phục và trực tiếp.
- Liệt kê tệp và tìm kiếm gốc giờ gộp việc liệt kê đồng thời, hỗ trợ các yêu cầu bền vững có thể hủy và ảnh chụp tiến trình, và giữ hành vi dự phòng có giới hạn dưới tải hệ thống tệp lớn.
- Gộp lô code-graph, tái sử dụng PowerShell chờ sẵn sàng, theo dõi cây tiến trình shell và vô hiệu hóa cache được củng cố trước công việc đồng thời và trạng thái cũ.

## v0.9.117 - 2026-08-11

- Gửi prompt trên desktop giờ hỗ trợ xếp hàng ngay bằng Enter và khôi phục chính xác bằng Esc văn bản và tệp đính kèm đang chờ, trong khi cuộn bản ghi hội thoại trì hoãn các hiệu chỉnh virtualizer khi người đọc đang chuyển động.
- Tiện ích trên desktop giờ trình bày các trình khởi chạy trực tiếp Studio, Terminal và Trình khám phá với mô tả được bản địa hóa, trong khi thanh hoạt động dùng nhận diện Tiện ích sáng tạo và cách trình bày mức dùng được làm mới.
- Các hành động kênh đã lỗi thời hướng tới mô hình và hạ tầng điều phối nhà cung cấp của chúng bị loại bỏ để danh mục công cụ được quảng bá khớp với bề mặt runtime.
- Hướng dẫn thực thi công cụ siết chặt bằng chứng gộp lô và xác minh trong cùng lượt, trong khi các đợt dồn hệ thống tệp, graph, patch và shell đồng thời có thêm xử lý threadpool, làn sinh tiến trình và áp lực khả năng tiếp cận có giới hạn.

## v0.9.116 - 2026-08-11

- Phân tích vòng Terminal-Bench H5 thêm các dấu vết tác vụ đạt điểm và số vòng tổng hợp cho so sánh cuối cùng ở mức suy luận cao.

## v0.9.115 - 2026-08-11

- Phân tích vòng Terminal-Bench H4 ghi lại các thăm dò tác vụ thành công ở mức suy luận cao và nhịp truy xuất, vá và xác minh của chúng.
- Hướng dẫn thực thi công cụ giờ coi các sự kiện tác vụ và các kiểm tra đã chứng minh là trạng thái đã biết bền vững và giữ xác minh patch trong cùng lượt thực thi.

## v0.9.114 - 2026-08-11

- Danh tính công cụ được đoán giờ được xác minh trước các lệnh gọi phụ thuộc, kèm phân tích vòng Terminal-Bench H3 ghi lại các mẫu truy xuất kết quả.

## v0.9.113 - 2026-08-11

- Hướng dẫn công cụ giờ gộp lô các mẫu bằng chứng riêng biệt và tránh kích hoạt công cụ trì hoãn hoặc dự án dư thừa, với phân tích vòng Terminal-Bench ghi lại các mẫu thăm dò nối tiếp còn lại.

## v0.9.112 - 2026-08-11

- Các bề mặt tiện ích, hoạt động, bản ghi hội thoại, cài đặt và kho trên desktop được đơn giản hóa quanh cấu hình tính năng tập trung và các hồi quy gọn.
- Khôi phục nhà cung cấp, chẩn đoán shell/list và xác minh phát hành được hợp nhất thành các suite quan trọng-khi-phát-hành nhỏ hơn mà không làm yếu hợp đồng truyền tải, asset hay đóng gói của chúng.

## v0.9.111 - 2026-08-11

- Điều hướng kho giờ dùng trực tiếp bề mặt công cụ tích hợp mà không có agent khám phá riêng, giảm chi phí định tuyến và cấu hình cũ.
- Các quyết định thử lại WebSocket OpenAI giữ các lỗi xác thực, giới hạn tốc độ và hủy hiện tại, trong khi khôi phục truyền tải phiên và khử trùng lặp hoàn tất được củng cố.
- Gộp lô công cụ, tản graph, báo cáo tiến độ, và hành vi bản ghi hội thoại, cài đặt và dock tiện ích trên desktop được tinh gọn với các hồi quy tập trung.
- Hồ sơ Terminal-Bench 2.1, các lần chạy có thể tiếp tục, snapshot harness bất biến và tính chi phí được siết chặt cho các so sánh gốc có thể tái lập.

## v0.9.110 - 2026-08-11

- Các truyền tải nhà cung cấp giờ giới hạn các lần đình trệ không-stream của Anthropic, phân biệt lỗi truyền tải có thể thử lại với từ chối của mô hình, giữ tính liên tục suy luận của OpenAI khi khôi phục, và khởi động trước các phiên WebSocket tương thích.
- Các công cụ patch, list và shell khôi phục các lệch đường dẫn hoặc ngữ cảnh duy nhất trong một lệnh gọi trong khi vẫn giữ các bảo vệ về mơ hồ, liên kết tượng trưng và lệnh phá hủy.
- Hoàn tất tiêu đề phiên và xử lý dự phòng nguồn Markdown bền vững hơn, với các hồi quy tập trung về nhà cung cấp, renderer, công cụ và định tuyến.
- Chẩn đoán Terminal-Bench 2.1, các baseline gốc công bằng, tính mức dùng và các thí nghiệm phát lại suy luận có thể tái lập được mở rộng.

## v0.9.109 - 2026-08-10

- Các lệnh shell hoàn tất với mã thoát khác không giờ được coi là kết quả lệnh thay vì lỗi công cụ, với trạng thái runtime và TUI nhất quán.
- Định tuyến công cụ, giới hạn khám phá, hợp đồng kiểu đầu ra và các suite hồi quy của chúng được siết chặt để tránh công việc dư thừa trong khi giữ các báo cáo ngắn gọn hướng tới người dùng.
- Gốc patch gọn giờ thiết lập cả ranh giới ghi lẫn hệ tọa độ đường dẫn tương đối, kể cả hướng dẫn khôi phục rõ ràng hơn.

## v0.9.108 - 2026-08-10

- Phân tích patch gọn chấp nhận các lớp bọc Begin/End cũ quanh các phần gọn trong khi để nguyên đầu vào V4A chuẩn.

## v0.9.107 - 2026-08-10

- Các phiên tự động hóa và benchmark không tương tác giờ tường minh dùng ngữ cảnh phê duyệt ngầm định, trong khi các quy trình tương tác giữ cổng phê duyệt của người dùng.

## v0.9.106 - 2026-08-10

- Các client MCP, khám phá công cụ, hướng dẫn, thực thi, làm mới trì hoãn và tháo dỡ được cô lập theo phạm vi runtime để các máy chủ cùng tên không thể rò rỉ qua các phiên đồng thời hoặc agent độc lập.

## v0.9.105 - 2026-08-10

- Truy cập từ xa chỉ còn là ứng dụng web: gói Capacitor/Android đã loại bỏ, các route tải APK, hook vỏ gốc và việc nối phiên bản phát hành di động bị gỡ bỏ, trong khi triển khai relay có thêm một bước chuẩn bị renderer tường minh.
- Các lệnh gọi công cụ giờ chuẩn hóa đầu vào dự án hiện tại thành đường dẫn tương đối gọn, từ chối các phạm vi không khớp hoặc dư thừa một cách nhất quán, và giữ tính tương đương giữa các hợp đồng công cụ shell, patch, graph, explore và tích hợp.
- Báo cáo ngữ cảnh tách mức dùng nhìn thấy bởi nhà cung cấp khỏi áp lực thu gọn và dự trữ đã cấu hình, trong khi chế độ suy nghĩ thích ứng của Anthropic để chế độ hiển thị cho API trừ khi người vận hành ghi đè tường minh.
- Các bản nháp tác vụ mới giữ tab dự án riêng của chúng khi chọn hoặc đăng ký một dự án, và các thay đổi Fast thành công của phiên gieo cho bản nháp khớp kế tiếp mà không thay một lựa chọn mô hình khác.

## v0.9.104 - 2026-08-09

- Định tuyến công cụ giờ định vị các tọa độ kho chưa biết một lần, gán mỗi khía cạnh bằng chứng cho một công cụ chuyên dụng, chỉ gộp lô các lệnh gọi độc lập, và giữ các chỉnh sửa văn bản và xác minh sau rào cản thực thi patch.
- Kiểm tra thư mục hiển thị tệp dotfile và siêu dữ liệu tệp mà không cần thăm dò bằng Shell, trong khi các quy trình không giao việc bỏ phần giao việc Lead không dùng và dùng một bề mặt công cụ nhỏ hơn, khớp khả năng.

## v0.9.103 - 2026-08-08

- Điều hướng, ô soạn thảo, Studio, cài đặt và bản ghi hội thoại trên desktop giờ dùng chung một bố cục đáp ứng chặt hơn, với việc theo dõi cuộn ảo mạnh hơn, xử lý tệp cục bộ và phạm vi kiểm thử hồi quy DOM được mở rộng.
- Renderer từ xa được phát hành như một ứng dụng web có thể cài đặt với manifest ổn định, biểu tượng và service worker chỉ-mạng, trong khi relay phục vụ các asset đó với các content type manifest và service-worker cần thiết.
- Thực thi Solo không còn mang các định nghĩa agent lỗi thời về debugger, tác vụ bộ lập lịch hay trình xử lý webhook và loại bỏ giao thức route/cache cũ của chúng, giữ các dịch vụ tích hợp tách biệt khỏi các agent tùy chỉnh có thể chỉnh sửa.
- Tạo ảnh Codex được lưu trữ tường minh chọn công cụ ảnh cho các mô hình được hỗ trợ, với phạm vi kiểm thử nội dung yêu cầu tập trung.

## v0.9.102 - 2026-08-08

- Nâng phiên bản bảo trì; không có thay đổi chức năng so với v0.9.101.

## v0.9.101 - 2026-08-08

- Escape giờ gọi lại các tin nhắn đã xếp hàng, chưa xử lý vào ô soạn thảo trước mọi thứ khác — thứ tự hàng đợi trước — nên một lần Esc giữa lượt chỉnh sửa tin nhắn tiếp theo đang chờ thay vì ngắt lượt; lần nhấn thứ hai vẫn hủy.
- Quy trình là các định nghĩa phong cách làm việc thuần túy: các gói không còn mang danh sách agent. Mọi agent đã định nghĩa (tích hợp và tùy chỉnh) đều khả dụng cho bất kỳ quy trình giao việc nào, Solo vẫn không giao việc qua `delegation: none`, và xóa một agent tùy chỉnh sẽ gỡ khỏi mọi bề mặt cùng lúc, kể cả khi khởi tạo theo tên.
- Cài đặt → Chung có thêm các công tắc độc lập Tìm kiếm web, Trình khám phá và Ghi nhớ; Ghi nhớ giờ kiểm soát các công cụ ghi nhớ/recall cùng việc chèn ghi nhớ cốt lõi, trong khi các chu kỳ ghi nhớ nền chuyển sang Ngữ cảnh như một công tắc riêng.
- Các lần chạy vai trò headless và phiên bench bắt đầu với khám phá, tìm kiếm web và ghi nhớ tắt (bề mặt cổ điển) và bật lại theo từng lần chạy qua cờ hoặc biến MIXDOG_FEATURE_*.
- Chính sách công cụ chung bỏ vòng xác minh bắt buộc sau chỉnh sửa, lấy bằng chứng rẻ nhất đủ dùng cho mỗi tra cứu, và định nghĩa explore là tìm kiếm nguồn thuần túy trên cây nguồn và tệp với một mục tiêu cụ thể cho mỗi truy vấn.

## v0.9.100 - 2026-08-07

- Kiểu dáng lệnh Ngữ cảnh không còn phụ thuộc vào việc mở Cài đặt trước hay va chạm với lớp context toàn cục của Monaco, và việc gắn lại bản ghi hội thoại không còn hoàn tác một chuyển động bánh xe nhỏ của người đọc.
- Các trình đóng gói desktop giờ khôi phục các lần tải npm bằng khóa cache chỉ-phụ-thuộc, nên các dấu phiên bản phát hành không khởi động nguội mọi lần cài nền tảng.
- Các bản nháp ẩn được coi là công việc có thể tiếp tục thay vì các bản phát hành đã xuất bản, ngăn các bản phát hành thất bại tiêu tốn thêm một phiên bản vá.

## v0.9.99 - 2026-08-07

- Kiểu chữ bản ghi hội thoại desktop giờ tách nội dung, trạng thái vận hành và siêu dữ liệu thành một thứ bậc ổn định hơn, trong khi Fast dùng một biểu tượng trạng thái gọn.
- Truy xuất của trình khám phá giờ tản mọi khía cạnh định vị cụ thể một lần, giữ nguyên văn các đường dẫn trả về, và dừng khôi phục có giới hạn thay vì trả về một neo yếu hoặc được dựng lại.
- Việc đọc danh mục mô hình đồng bộ không còn khởi chạy một yêu cầu mạng toàn cục ngầm định. Khởi động trước phiên vẫn là chủ sở hữu duy nhất của I/O danh mục từ xa, nên các truyền tải do nhà cung cấp chèn vào vẫn kín trên một bản cài nguội.
- Làn phát hành cô lập giờ chuẩn bị một runtime code-graph gốc đã xác minh một cách tường minh thay vì dựa vào một tệp nhị phân môi trường do job trước để lại.
- Các asset phát hành macOS Intel dùng các lần tải lên HTTP/1.1 có giới hạn, từng tệp một, kèm kiểm tra hoàn tất từ xa và thử lại, ngăn một lần truyền CLI bị đình trệ giữ toàn bộ bản phát hành vô thời hạn.
- Khôi phục bản phát hành cùng phiên bản chưa xuất bản giờ gộp các ghi chú đã tích lũy của nó vào phiên bản đó trước khi xuất bản thay vì để công việc đã phát hành bị đánh dấu là Unreleased.

## v0.9.98 - 2026-08-07

- Ghép nối trình duyệt từ xa giờ thiết lập một kênh mã hóa đầu cuối đã xác thực trước khi bất kỳ trạng thái phiên, dữ liệu terminal hay payload RPC nào có thể đi qua relay; các làn media không mã hóa vẫn đóng.
- Tệp đính kèm trên desktop giữ danh tính và siêu dữ liệu tệp qua ranh giới phiên, với trích xuất ảnh/PDF có giới hạn và chuẩn hóa media dùng chung cho đầu vào nhà cung cấp.
- Hướng dẫn làm quen trên desktop và văn bản cài đặt liên quan được bản địa hóa trên mọi ngôn ngữ đã phát hành, trong khi soạn IME, theo dõi bản ghi hội thoại ảo và các điều khiển chế độ nhanh hoạt động nhất quán trong các ngăn chạy lâu.
- Khôi phục phiên, giao tin nhắn đang chờ, lưu đệm danh mục nhà cung cấp, tạo tiêu đề, snapshot worktree và chỉ số runtime có giới hạn được siết chặt quanh dịch vụ phiên hợp nhất.
- Xác thực phát hành được chia thành các làn song song, biên dịch desktop chồng lấn với các cổng, các runtime đã chuẩn bị được lưu đệm, và các gói nền tảng tải lên một bản nháp ẩn duy nhất trước khi xuất bản nguyên tử. Các phụ thuộc chỉ dành cho renderer không còn bị nhân đôi trong kho lưu trữ desktop, giảm bộ cài Windows khoảng một phần ba.

## v0.9.97 - 2026-08-07

- Giao thức phiên 1 giờ mang một chỉ mục tương thích tường minh, cho phép các client mới hơn từ chối các daemon cũ hơn trong khi các client cũ hơn có thể gắn vào qua bề mặt tương thích được hỗ trợ mà không cần các ngăn xếp engine/backend song song.
- Các luồng desktop, terminal, kênh, OAuth và ghi nhớ giờ dùng chung daemon phiên hợp nhất toàn máy; các truyền tải engine/backend lỗi thời, phương án dự phòng và lớp tương thích đã bị loại khỏi nhánh phát triển.
- Các cổng quyền sở hữu phiên và khối lượng công cụ giờ điều phối công việc shell, patch, read, code-graph, ghi nhớ và kênh song song với việc tiếp nhận công bằng, ít I/O trùng lặp hơn, và phạm vi hủy/khôi phục mạnh hơn.
- Focus đa ngăn trên desktop, kéo tab, trạng thái xem lại, thông báo, đặt tên nhà cung cấp, chẩn đoán trình cập nhật và đóng gói cập nhật cho nhà phát triển được siết chặt, với các bài kiểm thử hồi quy renderer và truyền tải phiên mở rộng.
- Các lệnh tái tạo Terminal-Bench và xác thực chi phí giờ trỏ tới đúng lần chạy đã lưu trữ và thất bại rõ ràng khi bộ thử nghiệm được yêu cầu không có.

## v0.9.96 - 2026-08-07

- Kỷ luật phát hành giờ yêu cầu mọi gói ứng dụng được nâng phiên bản trước khi giao thức đường truyền của engine thay đổi, giữ các phiên bản workspace đồng bộ, và xuất bản danh tính đang chờ đó mà không tăng lần thứ hai ngoài ý muốn.
- Các bề mặt phát triển và đã cài tiếp tục dùng chung kho dữ liệu và xác thực hiện có; kỷ luật giao thức/phiên bản ngăn lệch daemon cùng phiên bản mà không giấu thông tin xác thực sau một hồ sơ mới.
- Xác thực phát hành giờ chặn việc đóng gói nền tảng và loại bỏ một lần chạy code-graph trùng lặp, tránh năm job đóng gói tốn kém khi một cổng tập trung thất bại.
- Xung đột giao thức trên desktop giờ giải thích đường khôi phục cập nhật/đóng-và-mở-lại thay vì hiện một ngoại lệ truyền tải phiên thô.
- Daemon giao thức-1 hợp nhất loại bỏ host phiên desktop trùng lặp, khôi phục hành vi kết nối lại/đồng bộ lại của daemon, và giữ công việc công cụ đã hoàn thành qua các ranh giới hết thời gian và hủy.

## v0.9.95 - 2026-08-06

- Một tiến trình toàn máy sở hữu mọi phiên đang chạy, và TUI terminal cùng mọi cửa sổ desktop gắn vào như các chế độ xem qua truyền tải HTTP+SSE 127.0.0.1, nên không có vai trò chủ sở hữu/người xem nào cần thương lượng giữa các bề mặt.
- Các prompt đã gửi không còn có thể bị mất giữa các bề mặt. Lần gửi của một chế độ xem daemon giữ câu trả lời đồng bộ nhưng được thử lại cho đến khi engine nhận (và giao lại sau khi daemon khởi động lại), lần gửi live-share được chủ sở hữu xác nhận và quay về spool bền vững khi bị từ chối hoặc không được xác nhận, và hàng đợi bỏ một id gửi được giao lại thay vì đăng tin nhắn hai lần.
- Chỉnh sửa đa client: tiếp tục một phiên mà chế độ xem khác đang giữ sẽ nhận engine trực tiếp đó thay vì nạp một bản sao thứ hai, các khung engine tản tới mọi chế độ xem, và một engine chỉ kết thúc cùng chế độ xem CUỐI CÙNG của nó — nên một terminal và một cửa sổ desktop có thể cùng điều khiển một phiên từng lượt một.

## v0.9.94 - 2026-08-05

- Thanh tab desktop co các tab cùng nhau về các mức sàn đang hoạt động/không hoạt động với mọi tab đều hiển thị thay vì cuộn, và các vỏ cảm ứng thu gọn thành một danh sách chuyển đổi tiêu đề + số lượng.
- Markdown đang phát chữa phần đuôi trực tiếp (`**`, `` ` ``, `~~` chưa đóng) và giới hạn khóa hình học mã có rào trong chunk riêng của nó, nên tiêu đề, danh sách và chữ đậm được định dạng trong khi mô hình vẫn đang gõ.
- Xem lại lượt chuyển vào dòng thời gian cuộn (diff lượt đi cùng luồng), chấm dứt việc dịch chuyển chồng ô soạn thảo khi vào phiên; các thông báo sắc cảnh báo giờ dùng cặp trạng thái hổ phách thay vì cặp trung tính.
- Dải chú thích gốc trong suốt để thanh tiêu đề DOM và lớp phủ hộp thoại làm mờ nó trực tiếp; cặp chuyển ngăn ◀ ▶ bị loại bỏ (Alt+Left/Right giữ vòng focus) và các hộp thoại dự án giữ quyền làm mờ thanh tiêu đề.
- Chụp giao diện desktop điều khiển Tác vụ mới và Cài đặt qua Ctrl+N / Ctrl+,, ghim ngôn ngữ chụp, và khẳng định bố cục cài đặt hẹp 360px.
- Tinh chỉnh cửa sổ bản ghi hội thoại TUI và harness jitter, cộng với các thăm dò race chọn phiên trên desktop.

## v0.9.93 - 2026-08-04

- Kiểm toán phụ thuộc về không trên core và desktop: `npm audit fix` cho fast-uri, ip-address, hono/@hono/node-server, undici gốc và brace-expansion; ghi đè undici lồng của discord.js được nâng lên 6.28.0; ghi đè `dompurify` của desktop `^3.4.12` xử lý lô XSS của Monaco.
- Kiểm toán tính năng README: mục workbench desktop, chi tiết hệ thống con ghi nhớ, ghép nối QR relay, cron giờ yên lặng và phiên âm Whisper cục bộ, các phiên ngăn song song, trình hướng dẫn làm quen.
- Discord: loại bỏ lệnh gạch chéo đã đăng ký cuối cùng (`/stop`); khởi động vẫn xóa các tập lệnh toàn cục/guild cũ.
- Terminal-Bench 2.1: kết quả đã sửa, các biểu đồ so sánh thay thế, và các script tái tạo/xác minh.
- CI: Deploy giờ là điểm vào phát hành duy nhất (chuỗi cung ứng token được gộp vào, cửa hậu push thẻ bị loại bỏ) với một cổng phát hành nhật ký thay đổi.
- Thống nhất phiên bản gói ở 0.9.92 (di động/relay đồng bộ) và nén lịch sử kho về một gốc sạch.

## v0.9.92 - 2026-08-02

- Bản phát hành cơ sở: gói npm, bộ cài desktop và các asset chuỗi cung ứng gốc (runtime, patch, graph, token, runtime giọng nói).
