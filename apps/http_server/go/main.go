// Go port of the HTTP server benchmark application.
package main

import (
	"encoding/json"
	"errors"
	"fmt"
	"net"
	"os"
	"strconv"
	"strings"
	"time"
)

func fail(msg string, code int) {
	fmt.Fprintln(os.Stderr, "error:", msg)
	os.Exit(code)
}

func parsePort(raw string) (int, bool) {
	if raw == "" {
		return 0, false
	}
	p, err := strconv.ParseInt(raw, 10, 64)
	if err != nil || p < 1 || p > 65535 {
		return 0, false
	}
	return int(p), true
}

func reasonFor(code int) string {
	switch code {
	case 200:
		return "OK"
	case 400:
		return "Bad Request"
	case 404:
		return "Not Found"
	case 405:
		return "Method Not Allowed"
	case 408:
		return "Request Timeout"
	case 413:
		return "Payload Too Large"
	case 501:
		return "Not Implemented"
	}
	return "Error"
}

func sendResponse(c net.Conn, code int, ctype, body string) {
	head := "HTTP/1.1 " + strconv.Itoa(code) + " " + reasonFor(code) +
		"\r\nContent-Type: " + ctype +
		"\r\nContent-Length: " + strconv.Itoa(len(body)) +
		"\r\nConnection: close\r\n\r\n"
	c.SetWriteDeadline(time.Now().Add(500 * time.Millisecond))
	c.Write([]byte(head + body))
}

func sendError(c net.Conn, code int, msg string) {
	sendResponse(c, code, "application/json", "{\"error\":\""+msg+"\"}\n")
}

func isTchar(b byte) bool {
	if (b >= '0' && b <= '9') || (b >= 'A' && b <= 'Z') || (b >= 'a' && b <= 'z') {
		return true
	}
	return strings.IndexByte("!#$%&'*+-.^_`|~", b) >= 0
}

func isToken(s string) bool {
	if s == "" {
		return false
	}
	for i := 0; i < len(s); i++ {
		if !isTchar(s[i]) {
			return false
		}
	}
	return true
}

func drainAndClose(c net.Conn) {
	if tc, ok := c.(*net.TCPConn); ok {
		tc.CloseWrite()
	}
	c.SetReadDeadline(time.Now().Add(50 * time.Millisecond))
	deadline := time.Now().Add(300 * time.Millisecond)
	buf := make([]byte, 4096)
	drained := 0
	for drained < 1048576 && time.Now().Before(deadline) {
		n, err := c.Read(buf)
		drained += n
		if err != nil || n == 0 {
			break
		}
	}
	c.Close()
}

func readChunk(c net.Conn, totalDeadline time.Time) ([]byte, bool, bool) {
	// returns data, timedOut, ok
	if time.Now().After(totalDeadline) {
		return nil, true, false
	}
	c.SetReadDeadline(time.Now().Add(500 * time.Millisecond))
	buf := make([]byte, 8192)
	n, err := c.Read(buf)
	if err != nil {
		var ne net.Error
		if errors.As(err, &ne) && ne.Timeout() {
			return nil, true, false
		}
		return nil, false, n > 0
	}
	return buf[:n], false, true
}

func handleClient(c net.Conn) {
	totalDeadline := time.Now().Add(2000 * time.Millisecond)
	var buf []byte
	headerEnd := -1
	for headerEnd < 0 {
		chunk, timedOut, ok := readChunk(c, totalDeadline)
		if timedOut {
			sendError(c, 408, "request timeout")
			return
		}
		if len(chunk) == 0 {
			if len(buf) > 0 {
				sendError(c, 400, "bad request")
			}
			return
		}
		if !ok && len(chunk) == 0 {
			if len(buf) > 0 {
				sendError(c, 400, "bad request")
			}
			return
		}
		buf = append(buf, chunk...)
		idx := strings.Index(string(buf), "\r\n\r\n")
		if idx >= 0 {
			if idx+4 > 8192 {
				sendError(c, 413, "payload too large")
				return
			}
			headerEnd = idx
		} else if strings.Contains(string(buf), "\n\n") {
			sendError(c, 400, "bad request")
			return
		} else if len(buf) >= 8192 {
			sendError(c, 413, "payload too large")
			return
		}
	}

	header := string(buf[:headerEnd])
	body := append([]byte(nil), buf[headerEnd+4:]...)
	lineEnd := strings.Index(header, "\r\n")
	reqLine := header
	if lineEnd >= 0 {
		reqLine = header[:lineEnd]
	}
	parts := strings.Split(reqLine, " ")
	if len(parts) != 3 || parts[0] == "" || parts[1] == "" || parts[2] == "" ||
		strings.IndexByte(reqLine, 0) >= 0 {
		sendError(c, 400, "bad request")
		return
	}
	method, path, version := parts[0], parts[1], parts[2]
	if !isToken(method) || path[0] != '/' {
		sendError(c, 400, "bad request")
		return
	}
	for i := 0; i < len(path); i++ {
		if path[i] <= ' ' || path[i] >= 0x7f {
			sendError(c, 400, "bad request")
			return
		}
	}
	if version != "HTTP/1.0" && version != "HTTP/1.1" {
		sendError(c, 400, "bad request")
		return
	}

	contentLength := 0
	sawContentLength := false
	sawTransferEncoding := false
	transferEncoding := ""
	contentTooLarge := false
	if lineEnd >= 0 {
		rest := header[lineEnd+2:]
		for _, ln := range strings.Split(rest, "\r\n") {
			if ln == "" {
				continue
			}
			colon := strings.IndexByte(ln, ':')
			if colon <= 0 {
				sendError(c, 400, "bad request")
				return
			}
			rawKey := ln[:colon]
			if !isToken(rawKey) {
				sendError(c, 400, "bad request")
				return
			}
			rawVal := ln[colon+1:]
			for i := 0; i < len(rawVal); i++ {
				b := rawVal[i]
				if !(b == '\t' || (b >= ' ' && b != 0x7f)) {
					sendError(c, 400, "bad request")
					return
				}
			}
			key := strings.ToLower(rawKey)
			val := strings.Trim(rawVal, " \t")
			if key == "transfer-encoding" {
				if sawTransferEncoding {
					sendError(c, 400, "bad request")
					return
				}
				sawTransferEncoding = true
				transferEncoding = strings.ToLower(val)
			}
			if key == "content-length" {
				if sawContentLength {
					sendError(c, 400, "bad request")
					return
				}
				sawContentLength = true
				if val == "" {
					sendError(c, 400, "bad request")
					return
				}
				cl := 0
				over := false
				for i := 0; i < len(val); i++ {
					ch := val[i]
					if ch < '0' || ch > '9' {
						sendError(c, 400, "bad request")
						return
					}
					d := int(ch - '0')
					if !over {
						if cl > (8192-d)/10 {
							over = true
						} else {
							cl = cl*10 + d
						}
					}
				}
				if over {
					contentTooLarge = true
				} else {
					contentLength = cl
				}
			}
		}
	}

	if sawTransferEncoding && sawContentLength {
		sendError(c, 400, "bad request")
		return
	}
	if sawTransferEncoding {
		if transferEncoding == "" {
			sendError(c, 400, "bad request")
			return
		}
		if transferEncoding != "identity" {
			sendError(c, 501, "transfer encoding not supported")
			return
		}
	}
	if contentTooLarge || contentLength > 8192 {
		sendError(c, 413, "payload too large")
		return
	}

	if len(body) > contentLength {
		body = body[:contentLength]
	}
	for len(body) < contentLength {
		chunk, timedOut, _ := readChunk(c, totalDeadline)
		if timedOut {
			sendError(c, 408, "request timeout")
			return
		}
		if len(chunk) == 0 {
			sendError(c, 400, "bad request")
			return
		}
		body = append(body, chunk...)
		if len(body) > contentLength {
			body = body[:contentLength]
		}
	}

	if path == "/health" {
		if method != "GET" {
			sendError(c, 405, "method not allowed")
			return
		}
		sendResponse(c, 200, "application/json", "{\"status\":\"ok\"}\n")
		return
	}
	if path == "/json" {
		if method != "GET" {
			sendError(c, 405, "method not allowed")
			return
		}
		sendResponse(c, 200, "application/json", "{\"ok\":true,\"service\":\"http-server\"}\n")
		return
	}
	if path == "/hello" {
		if method != "GET" {
			sendError(c, 405, "method not allowed")
			return
		}
		sendResponse(c, 200, "text/plain", "hello\n")
		return
	}
	if path == "/echo" {
		if method != "POST" {
			sendError(c, 405, "method not allowed")
			return
		}
		if !json.Valid(body) {
			sendError(c, 400, "invalid json")
			return
		}
		sendResponse(c, 200, "application/json", string(body))
		return
	}
	sendError(c, 404, "not found")
}

func main() {
	args := os.Args
	if len(args) > 2 {
		fail("usage: server [port]", 1)
	}
	port := 8080
	if len(args) == 2 {
		p, ok := parsePort(args[1])
		if !ok {
			fail("invalid port", 1)
		}
		port = p
	}
	ln, err := net.Listen("tcp", ":"+strconv.Itoa(port))
	if err != nil {
		fail("cannot listen on port "+strconv.Itoa(port), 1)
	}
	defer ln.Close()
	for {
		c, err := ln.Accept()
		if err != nil {
			time.Sleep(10 * time.Millisecond)
			continue
		}
		go func(conn net.Conn) {
			handleClient(conn)
			drainAndClose(conn)
		}(c)
	}
}
