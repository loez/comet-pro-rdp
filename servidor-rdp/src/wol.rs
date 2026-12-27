//! Wake-on-LAN: acorda o computador controlado quando uma sessão começa.

use std::net::{Ipv4Addr, SocketAddr, UdpSocket};

use anyhow::{Context as _, ensure};
use tracing::{info, warn};

pub type Mac = [u8; 6];

/// Porta "discard", a usual do Wake-on-LAN.
const PORTA: u16 = 9;

/// Lê `aa:bb:cc:dd:ee:ff` (ou com hífens).
pub fn ler_mac(texto: &str) -> anyhow::Result<Mac> {
    let partes: Vec<&str> = texto.split([':', '-']).collect();
    ensure!(
        partes.len() == 6 && partes.iter().all(|p| p.len() == 2),
        "endereço MAC inválido: {texto}"
    );
    let mut mac = [0; 6];
    for (byte, parte) in mac.iter_mut().zip(partes) {
        *byte = u8::from_str_radix(parte, 16)
            .with_context(|| format!("endereço MAC inválido: {texto}"))?;
    }
    Ok(mac)
}

/// Seis bytes `FF` e o endereço repetido 16 vezes.
fn pacote(mac: Mac) -> Vec<u8> {
    let mut pacote = vec![0xFF; 6];
    pacote.extend(mac.repeat(16));
    pacote
}

fn enviar(socket: &UdpSocket, destino: SocketAddr, enderecos: &[Mac]) -> std::io::Result<()> {
    for &mac in enderecos {
        socket.send_to(&pacote(mac), destino)?;
    }
    Ok(())
}

/// Manda o pacote para a rede local. Uma falha não impede a sessão.
pub fn acordar(enderecos: &[Mac]) {
    let resultado = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).and_then(|socket| {
        socket.set_broadcast(true)?;
        enviar(&socket, (Ipv4Addr::BROADCAST, PORTA).into(), enderecos)
    });
    match resultado {
        Ok(()) => info!(computadores = enderecos.len(), "Wake-on-LAN enviado"),
        Err(erro) => warn!(%erro, "não foi possível enviar o Wake-on-LAN"),
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn mac() {
        assert_eq!(
            ler_mac("0A:1b:2C:3d:4E:5f").unwrap(),
            [10, 27, 44, 61, 78, 95]
        );
        for ruim in [
            "",
            "0a1b2c3d4e5f",
            "0a:1b:2c:3d:4e",
            "0a:1b:2c:3d:4e:zz",
            "a:1b:2c:3d:4e:5f",
        ] {
            assert!(ler_mac(ruim).is_err(), "{ruim}");
        }
    }

    #[test]
    fn pacote_magico_chega() {
        let ouvinte = UdpSocket::bind("127.0.0.1:0").unwrap();
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let mac = [1, 2, 3, 4, 5, 6];
        enviar(&socket, ouvinte.local_addr().unwrap(), &[mac]).unwrap();
        let mut recebido = [0; 200];
        let (tamanho, _) = ouvinte.recv_from(&mut recebido).unwrap();
        assert_eq!(tamanho, 102);
        assert_eq!(recebido[..6], [0xFF; 6]);
        assert!(recebido[6..102].chunks(6).all(|c| c == mac));
    }
}
