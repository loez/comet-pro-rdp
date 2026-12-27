#!/usr/bin/env python3
"""kvmd falso para testes: HTTP e websocket num socket Unix.

uso: kvmd_falso.py <socket> <registro.jsonl>

Usuario "admin", senha "certa". As senhas "doispassos" e "bloqueado" simulam
essas respostas. Cada pedido e cada mensagem binaria vira uma linha JSON.

Controle (sem autenticacao): POST /_/derrubar fecha os websockets;
POST /_/leds?caps=1&num=0 envia o estado dos LEDs.
POST /_/fonte?online=0 envia o estado da fonte de video.
POST /_/logout_lento faz o logout demorar.
POST /_/sem_altgr passa a recusar o keymap en-us-altgr-intl.
POST /_/expirar invalida os tokens depois da proxima imagem gravada.
POST /_/msd_falha?codigo=507 faz a proxima gravacao de imagem falhar.
POST /_/msd_conectada?imagem=x.iso conecta outra midia.

A senha "semdoispassos" entra como a certa, com two_step_required falso.
"""

import base64
import hashlib
import json
import os
import socket
import socketserver
import struct
import sys
import threading
import time
from urllib.parse import parse_qs, urlsplit

trava = threading.Lock()
tokens = set()
canais = []
registro = None
atraso_do_logout = 0
sem_altgr = False
expirar = False
msd_falha = 0
msd = {"imagens": [], "imagem": None, "conectada": False}
leds = {"caps": False, "num": False, "scroll": False}


def anotar(**campos):
    with trava:
        registro.write(json.dumps(campos, ensure_ascii=False) + "\n")
        registro.flush()


def quadro(opcode, dados):
    cabecalho = bytes([0x80 | opcode])
    if len(dados) < 126:
        cabecalho += bytes([len(dados)])
    else:
        cabecalho += bytes([126]) + struct.pack(">H", len(dados))
    return cabecalho + dados


def estado_hid():
    evento = {"event_type": "hid", "event": {"online": True, "keyboard": {"online": True, "leds": leds}}}
    return quadro(1, json.dumps(evento).encode())


class Atendimento(socketserver.StreamRequestHandler):
    def responder(self, status, corpo):
        dados = json.dumps(corpo).encode()
        cabecalho = (
            f"HTTP/1.1 {status} X\r\nContent-Type: application/json\r\n"
            f"Content-Length: {len(dados)}\r\nConnection: close\r\n\r\n"
        )
        try:
            self.wfile.write(cabecalho.encode() + dados)
        except BrokenPipeError:
            pass  # o cliente desistiu do pedido

    def handle(self):
        linha = self.rfile.readline().decode()
        if not linha:
            return
        metodo, alvo, _ = linha.split()
        cabecalhos = {}
        while True:
            h = self.rfile.readline().decode().strip()
            if not h:
                break
            nome, valor = h.split(":", 1)
            cabecalhos[nome.lower()] = valor.strip()
        corpo = self.rfile.read(int(cabecalhos.get("content-length", 0)))
        url = urlsplit(alvo)
        consulta = {k: v[0] for k, v in parse_qs(url.query).items()}

        if url.path == "/_/logout_lento":
            global atraso_do_logout
            atraso_do_logout = 0.5
            return self.responder(200, {"ok": True})
        if url.path == "/_/sem_altgr":
            global sem_altgr
            sem_altgr = True
            return self.responder(200, {"ok": True})
        global expirar, msd_falha
        if url.path == "/_/expirar":
            expirar = True
            return self.responder(200, {"ok": True})
        if url.path == "/_/msd_falha":
            msd_falha = int(consulta["codigo"])
            return self.responder(200, {"ok": True})
        if url.path == "/_/msd_conectada":
            nome = consulta["imagem"]
            msd.update(imagens=msd["imagens"] + [nome], imagem=nome, conectada=True)
            return self.responder(200, {"ok": True})
        if url.path == "/_/derrubar":
            self.responder(200, {"ok": True})
            with trava:
                for c in canais:
                    c.shutdown(socket.SHUT_RDWR)
            return
        if url.path == "/_/leds":
            leds.update({k: v == "1" for k, v in consulta.items()})
            with trava:
                for c in canais:
                    c.sendall(estado_hid())
            return self.responder(200, {"ok": True})

        if url.path == "/_/fonte":
            fonte = {"online": consulta["online"] == "1", "resolution": {"width": 1920, "height": 1080}}
            evento = {"event_type": "streamer", "event": {"streamer": {"source": fonte}}}
            with trava:
                for c in canais:
                    c.sendall(quadro(1, json.dumps(evento).encode()))
            return self.responder(200, {"ok": True})

        if url.path == "/auth/login":
            campos = {k: v[0] for k, v in parse_qs(corpo.decode()).items()}
            usuario, senha = campos.get("user"), campos.get("passwd")
            anotar(tipo="login", usuario=usuario, ip=cabecalhos.get("x-real-ip"), expire=campos.get("expire"))
            if senha == "doispassos":
                return self.responder(200, {"ok": True, "result": {"two_step_required": True, "two_step_token": "x"}})
            if senha == "bloqueado":
                return self.responder(429, {"ok": False, "result": {"remaining_time": 123}})
            extra = {}
            if senha == "semdoispassos":
                senha, extra = "certa", {"two_step_required": False}
            if usuario != "admin" or senha != "certa":
                return self.responder(403, {"ok": False, "result": {}})
            token = os.urandom(32).hex()
            with trava:
                tokens.add(token)
            return self.responder(200, {"ok": True, "result": {"token": token, **extra}})

        if cabecalhos.get("token") not in tokens:
            anotar(tipo="sem_token", caminho=url.path)
            return self.responder(403, {"ok": False, "result": {}})

        if url.path == "/ws":
            return self.websocket(metodo, consulta, cabecalhos)
        if url.path == "/auth/logout":
            time.sleep(atraso_do_logout)
            with trava:
                tokens.discard(cabecalhos["token"])
            anotar(tipo="logout")
        elif url.path == "/msd":
            imagem = {"name": msd["imagem"]} if msd["imagem"] else None
            estado = {"drive": {"image": imagem, "connected": msd["conectada"]}, "storage": {"images": {n: {} for n in msd["imagens"]}}}
            return self.responder(200, {"ok": True, "result": estado})
        elif url.path.startswith("/msd/"):
            anotar(tipo="msd", caminho=url.path, consulta=consulta, bytes=len(corpo), sha=hashlib.sha256(corpo).hexdigest())
            nome = consulta.get("image")
            if url.path == "/msd/write":
                if msd_falha:
                    codigo, msd_falha = msd_falha, 0
                    return self.responder(codigo, {"ok": False, "result": {}})
                msd["imagens"].append(nome)
                if expirar:
                    expirar = False
                    with trava:
                        tokens.clear()
            elif url.path == "/msd/remove":
                if nome not in msd["imagens"] or msd["conectada"]:
                    return self.responder(400, {"ok": False, "result": {}})
                msd["imagens"].remove(nome)
                if msd["imagem"] == nome:
                    msd["imagem"] = None
            elif url.path == "/msd/set_params":
                msd["imagem"] = nome
            elif url.path == "/msd/set_connected":
                msd["conectada"] = consulta["connected"] == "1"
        elif url.path == "/hid/print" and sem_altgr and consulta.get("keymap") == "en-us-altgr-intl":
            anotar(tipo="print_recusado", texto=corpo.decode())
            return self.responder(400, {"ok": False, "result": {}})
        elif url.path == "/hid/print":
            anotar(tipo="print", consulta=consulta, texto=corpo.decode())
            # Texto "demorado": segura a resposta até o cliente desistir.
            if corpo == b"demorado":
                self.connection.settimeout(10)
                try:
                    if not self.connection.recv(1):
                        anotar(tipo="print_cancelado")
                except OSError:
                    pass
                return
        elif url.path in ("/hid/set_params", "/streamer/set_params"):
            anotar(tipo="set_params", caminho=url.path, consulta=consulta)
        else:
            return self.responder(404, {"ok": False, "result": {}})
        self.responder(200, {"ok": True, "result": {}})

    def websocket(self, metodo, consulta, cabecalhos):
        aceite = base64.b64encode(
            hashlib.sha1((cabecalhos["sec-websocket-key"] + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").encode()).digest()
        ).decode()
        self.wfile.write(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
            f"Sec-WebSocket-Accept: {aceite}\r\n\r\n".encode()
        )
        anotar(tipo="ws_aberto", metodo=metodo, consulta=consulta, agente=cabecalhos.get("user-agent"))
        with trava:
            canais.append(self.connection)
        try:
            self.connection.sendall(quadro(1, json.dumps({"event_type": "loop", "event": {}}).encode()))
            self.connection.sendall(estado_hid())
            self.connection.sendall(quadro(9, b"oi"))  # ping
            while True:
                cabecalho = self.rfile.read(2)
                if len(cabecalho) < 2:
                    break
                opcode, tamanho = cabecalho[0] & 0x0F, cabecalho[1] & 0x7F
                if tamanho == 126:
                    tamanho = struct.unpack(">H", self.rfile.read(2))[0]
                elif tamanho == 127:
                    tamanho = struct.unpack(">Q", self.rfile.read(8))[0]
                mascara = self.rfile.read(4)
                dados = bytes(b ^ mascara[i % 4] for i, b in enumerate(self.rfile.read(tamanho)))
                if opcode == 8:
                    self.connection.sendall(quadro(8, dados))
                    break
                if opcode == 10:
                    anotar(tipo="pong", dados=dados.decode())
                if opcode == 2:
                    anotar(tipo="bin", hex=dados.hex())
        except OSError:
            pass
        finally:
            with trava:
                canais.remove(self.connection)
            anotar(tipo="ws_fechado")


class Servidor(socketserver.ThreadingUnixStreamServer):
    daemon_threads = True


if __name__ == "__main__":
    caminho, arquivo = sys.argv[1], sys.argv[2]
    registro = open(arquivo, "a", encoding="utf-8")
    pai = os.getppid()

    def vigiar():
        while os.getppid() == pai:
            time.sleep(0.5)
        os._exit(0)

    threading.Thread(target=vigiar, daemon=True).start()
    with Servidor(caminho, Atendimento) as servidor:
        servidor.serve_forever()
