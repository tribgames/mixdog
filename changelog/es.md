# Registro de cambios

Cambios destacados, de más reciente a más antiguo. El pipeline de Deploy se niega a publicar mientras
la sección Unreleased esté vacía, y la marca con la versión publicada.

## Unreleased

<!-- release banner
title: ¿Qué modelo debe usar cada rol?
text: Consulta la orquestación que usa el mantenedor de Mixdog y una opción para una sola suscripción.
picture: drawn:roles
alt: Lead asignando trabajo a Worker, Reviewer y Web Search, cada rol con un modelo distinto
open: blog:orchestration-models

title: ¿Mixdog hace más tonta a tu IA?
text: Cómo evita Mixdog releer las mismas instrucciones y registros sin reducir el esfuerzo de razonamiento.
picture: drawn:reading
alt: Dos barras para la misma tarea: un chat y archivos leídos una y otra vez frente a leídos una sola vez
open: blog:does-mixdog-make-ai-dumber

title: Estadísticas de Mixdog, ahora abiertas
text: Gracias a quienes comparten datos anónimos, publicamos estadísticas reales de programación con IA por el bien común.
picture: drawn:stats
alt: Pequeñas piezas de varias personas uniéndose para formar un solo gráfico
open: site:stats
-->

Esta actualización conserva mejor lo conversado al compactar chats largos, permite resolver de una vez los problemas que encuentra Doctor y corrige que la aplicación de escritorio se vuelva poco a poco más lenta tras un uso prolongado.

### Nuevas funciones

- **Responder directamente en las tarjetas** — Se añadió la posibilidad de escribir tu propia respuesta también en tarjetas de aprobaciones, comandos y secretos; valores como los tokens se quedan en la tarjeta, incluso en el teléfono, y no pasan al chat.
- **Ancho de la conversación** — Se añadió la opción de elegir Predeterminado, Amplio o Ancho completo para las conversaciones en Configuración → Tema (#711).
- **`localhost` en el teléfono** — Se añadió la apertura directa de páginas `localhost` de tu PC en el panel del navegador del teléfono. Las páginas que el teléfono no puede mostrar siguen abriéndose como vista del navegador del PC.
- **Fórmulas en frases y tablas** — Se añadió la visualización de `$...$` como fórmulas matemáticas dentro de frases y tablas. Los precios como `$10` y las variables como `$PATH` siguen siendo texto (#712).
- **Reparar conversaciones dañadas** — Se añadió un aviso sobre el editor de mensajes con «Reparar» para conservar todo hasta el punto del daño, o «Continuar en una sesión nueva» cuando no se puede reparar (#702).
- **Doctor** — Se añadieron botones individuales por problema y «Resolver todo» para los que se arreglan automáticamente dentro de Doctor (abierto desde «Ejecutar diagnóstico» en Configuración → Sistema → Diagnóstico).
- **Cuota diaria de modelos** — Se añadió en Estadísticas una curva que muestra cómo varió día a día la cuota de los cinco modelos más usados.
- **Tutorial** — La guía tras el onboarding en PC ahora recorre paso a paso las pantallas principales, y se añadió «Ver de nuevo» en Configuración → General → Tutorial para volver a abrirla en cualquier momento.

### Cambios

- En las conversaciones con bots, estos ahora muestran en una tarjeta la publicación, el comentario o el correo completos que van a enviar por el navegador para que puedas editarlos antes; adjuntar archivos e iniciar sesión ya no piden confirmación.
- En el teléfono ahora también se abren archivos grandes, los vídeos se reproducen y se adelantan mientras se descargan, y los archivos de Office en Visualizar se descargan en su formato original.
- En Visualizar ahora puedes guardar archivos en su formato original, arrastrar imágenes ampliadas para desplazarte por ellas y abrir imágenes altas ajustadas al ancho del panel.
- Se ajustó la vista del navegador del PC en el teléfono para verse más nítida y moverse con mayor fluidez.
- Estadísticas admite ahora intervalos personalizados de hasta 90 días, y Rendimiento lista los modelos por nivel de razonamiento.
- En Estadísticas, el nivel recomendado ahora se calcula siempre sobre los últimos 30 días y solo aparece cuando ahorra cuota de forma clara.
- La página de Patrocinadores en Configuración ahora carga los patrocinadores y colaboradores actuales, y muestra la última lista sin conexión.
- Los comandos en segundo plano, como los servidores, ya no marcan una conversación como en curso salvo que el agente esté esperando su resultado.
- En Windows, la aplicación ahora se ralentiza menos cuando las compilaciones o pruebas ocupan todo el procesador.
- Las respuestas y conversaciones muy largas ahora se abren más rápido, empezando por el final (#709).
- Las páginas, los vídeos y Visualizar ocultos en la aplicación de escritorio ahora quedan en reposo para consumir menos memoria, mientras las llamadas, las grabaciones, el audio en reproducción y la imagen en imagen continúan.
- Se ajustó el icono de la aplicación para quitar el borde plateado y que se vea más nítido en tamaños pequeños.
- Se ajustaron los botones para que los inferiores en el teléfono compartan el ancho, los de añadir en listas usen un icono de más y Eliminar/Quitar usen texto rojo y un botón de confirmación en rojo sólido.
- Los desplegables en el PC ahora se ajustan al ancho de su texto en lugar de estirarse por toda la columna, de modo que la flecha queda junto al texto.
- En tabletas y PC con pantalla táctil, los botones visibles solo al pasar el ratón ahora se muestran al tocar, como quitar un adjunto o abrir y descartar archivos modificados; la lista de ramas en Control de código fuente tiene un menú `⋯`.
- El botón de modelo en PC y teléfono ahora muestra «Conectar un proveedor» cuando no hay ninguno conectado. Al pulsarlo se abre la configuración de Proveedores y, si Lead aún no tiene modelo, el primero que elijas se le asigna de inmediato.
- Al enviar con un modelo no disponible en PC y teléfono, ahora se abre el selector de modelos en lugar de fallar, conservando lo que habías escrito.
- Los mensajes de otra sesión o de un bot ahora muestran el nombre del remitente como una etiqueta encima del mensaje; púlsala para abrir esa conversación.
- Las imágenes y los vídeos que un agente inicia a la vez ahora informan una sola vez cuando terminan todos, ahorrando tokens; cada uno sigue apareciendo en cuanto está listo.
- Se cambió la compactación de conversaciones para recordar más de lo hablado antes en chats largos. Elegir un modelo más ligero como Maintainer ayuda a mantener bajos los costes de compactación.
- Se acortaron las instrucciones predeterminadas y las descripciones de las herramientas para ahorrar tokens en cada conversación.
- En Visualizar en el teléfono, tocar una opción ahora la selecciona y volver a tocarla la deselecciona.
- La página de onboarding ahora muestra primero ChatGPT, Claude, Antigravity y Grok y deja el resto plegado. Al conectar uno, puedes elegir allí mismo el modelo para conversar.
- La limpieza automática de worktrees ahora incluye también los que tienen cambios sin confirmar o commits sin fusionar: primero los guarda y los restaura exactamente como estaban al volver a abrir la conversación.
- En un teléfono o una ventana estrecha, pulsar «Listo» tras un paso delegado al navegador vuelve directamente a la conversación.
- Cuando el texto que un bot va a enviar por el navegador es demasiado largo en su tarjeta de confirmación, ahora indica cuántos caracteres quedan ocultos.
- Los bots ahora pueden responder o repreguntar al bot que les asignó la tarea, y el Límite de traspasos entre bots predeterminado sube de 3 a 10. Si ya elegiste otro valor, se mantiene (#553).

### Correcciones de errores

- Se actualizó Electron para corregir un fallo de seguridad conocido al analizar JSON (CVE-2026-143945).
- Se corrigió que Mixdog se cerrara solo cuando una página, como una ventana emergente de inicio de sesión, se cerraba mientras un agente usaba el navegador de la aplicación (#676).
- Se corrigió que los proyectos en una unidad de red asignada como `P:` se guardaran con su ruta `\\server`, lo que impedía volver a encontrarlos y hacía fallar las compilaciones (#713).
- Se corrigió que los reinicios o cierres inesperados a mitad de un trabajo perdieran informes de agentes o tareas en segundo plano e impidieran continuar respuestas que esperaban un comando; ahora se marca dónde se cortó la respuesta y los informes se entregan tras reiniciar.
- Se corrigió que el punto de lectura saltara al abrir un chat, contraer llamadas de herramientas, cargar imágenes o recibir una respuesta en streaming.
- Se corrigió que los rechazos por límite de uso provocaran errores repetidos o incorrectos o bloquearan otros modelos; ahora la cuenta o el modelo afectado pausa hasta que se restablezca el límite.
- Se corrigió que las respuestas de Antigravity fallaran al enviar un mensaje mientras estaba trabajando.
- Se corrigió que la terminal de una conversación se abriera en una carpeta distinta de su carpeta de trabajo.
- Se corrigió que la vista del navegador del PC en el teléfono cambiara de vídeo a imágenes fijas o mostrara la página anterior.
- Se corrigió que en el teléfono los desplegables y botones de menú se abrieran al empezar a desplazarse en lugar de hacerlo solo al pulsar (#717).
- Se corrigió que los toques accidentales en teléfonos, tabletas y PC con pantalla táctil activaran botones ocultos o cancelaran un trabajo de Studio en curso.
- Se corrigió que faltaran algunos planes en Estadísticas y que algunos trabajos se contaran dos veces.
- Se corrigió que el selector de modelos no mostrara ni permitiera elegir modelos en Bifurcar sesión, y que se estirara por toda la ventana al elegir el modelo de un agente.
- Se corrigió que las imágenes rechazadas por Dreamina quedaran en curso y bloquearan las siguientes; ahora fallan con el motivo de Dreamina y pausan brevemente las nuevas solicitudes.
- Se corrigió que las actualizaciones fallaran porque la versión anterior seguía cerrándose, incluso en Linux tras un cambio de hora del sistema y en servidores remotos ocupados.
- Se corrigió que los avisos sobre el editor de mensajes en el teléfono, como el límite de uso, flotaran separados en lugar de quedar pegados a él.
- Se corrigió que los mensajes enviados mientras un agente estaba trabajando no se guardaran en la memoria y que las conversaciones compactadas o interrumpidas faltaran en la búsqueda de conversaciones.
- Se corrigió que las instrucciones editadas a mitad de una conversación no surtieran efecto en esa conversación.
- Se corrigió que las páginas del panel lateral quitaran el foco al editor de mensajes.
- Se corrigió que un agente tardara varios minutos en reemplazar texto en documentos u hojas de cálculo grandes.
- Se corrigió que las tarjetas de confirmación de correo no mostraran CCO y que hacer Shift+clic para deseleccionar un rango en la limpieza de Almacenamiento seleccionara ese rango en su lugar (#722).
- Se corrigió que eliminar páginas de un PDF, reemplazar texto en Word o Excel y exportar PDF con LibreOffice pudieran alterar otro contenido u otros archivos (#722).
- Se corrigió que `mixdog exec` permaneciera abierto hasta una hora después de su respuesta cuando un servidor que había iniciado seguía en ejecución; ahora termina de inmediato y deja el servidor funcionando.
- Se corrigió que los programas abiertos por Mixdog se cerraran solos a los pocos minutos en Windows, o al cerrar o actualizar Mixdog en Windows y Linux (#726).
- Se corrigió que los programas abiertos por un comando ya finalizado se cerraran y los servidores dejados en ejecución por un agente se detuvieran en su siguiente salida al cerrar o actualizar Mixdog; los comandos aún en ejecución se detienen como antes.
- Se corrigió que la ventana del PC o el teléfono se desconectaran repetidamente cuando había varias tarjetas de aprobación en espera.
- Se corrigió que la compactación de una conversación se perdiera si el guardado fallaba brevemente al mismo tiempo.
- Se corrigió que `mixdog exec` dejara en ocasiones carpetas temporales sin eliminar.
- Se corrigió que escribir, desplazarse y abrir chats en la aplicación de escritorio se volviera poco a poco más lento tras un uso prolongado o al recorrer muchas imágenes de Studio.
- Se corrigió que la ventana de la aplicación de escritorio se quedara en blanco y se recargara al cambiar muchas veces entre conversaciones con una página de Visualizar abierta.
- Se corrigió que una programación o un webhook iniciado mientras un bot respondía mostrara texto interno sobre el editor de mensajes; ahora aparece con su propio nombre y termina al instante si se cancela.
- Se corrigió que una programación o un webhook en espera se ejecutara con permisos más amplios de lo previsto tras reiniciar la aplicación.
- Se corrigió que un bot en curso siguiera bloqueado al alcanzar el Límite de traspasos entre bots incluso tras responder en la conversación que asignó la tarea; ahora tu respuesta le permite continuar (#728).
- Se corrigió que un bot nunca recibiera de vuelta el resultado cuando una programación o un webhook le hacía delegar trabajo a otro bot (#529).
- Se corrigió que aprobar o fusionar en la pestaña de pull requests pudiera aplicarse a commits más recientes que los mostrados en pantalla.
- Se corrigió que cerrar una pestaña de archivo no abierta desde el reinicio se cerrara sin preguntar por los cambios sin guardar o no guardara al pulsar «Guardar».
- Se corrigió que al cambiar entre conversaciones o paneles divididos se perdieran el texto escrito en una tarjeta o el punto de lectura.

## v1.5.10 - 2026-12-28

<!-- release banner
title: Tu propio editor de mensajes
text: Muestra solo los botones y la información que más usas.
picture: drawn:composer
alt: La ficha Uso arrastrándose al editor de mensajes
open: settings:composer

title: Paneles flexibles
text: Consulta paneles como Archivos y Uso juntos de un vistazo.
picture: drawn:panels
alt: El panel Terminal arrastrándose debajo del panel Archivos
open: panel:files

title: Modo de ventana independiente
text: Abre un chat o una terminal en su propia ventana, incluso en otro monitor.
picture: drawn:windows
alt: Una pestaña de conversación arrastrándose fuera de la ventana principal a su propia ventana
open: window:conversation
-->

Esta versión te permite personalizar el editor de mensajes y el menú izquierdo en PC y teléfono, abrir conversaciones y herramientas en modo de ventana independiente y contraer el uso de herramientas en una sola línea sobre la respuesta.

### Nuevas funciones

- **Vista de respuesta** — Se añadió la opción de elegir «Completa» (predeterminada) o «Concisa» en Configuración → General → Vista de respuesta. Completa mantiene una línea de trabajo sobre cada texto; Concisa muestra una sola línea sobre el texto más reciente con lo que está ocurriendo en ese momento. Pulsa una línea para abrir el trabajo que contiene.
- **Visualización del razonamiento** — Se añadió la posibilidad de leer el razonamiento de un modelo cuando su proveedor lo comparte. Mientras el modelo piensa, su línea lo indica junto con el tiempo transcurrido; púlsala para leer el razonamiento.
- **Almacenamiento** — Se añadió Configuración → Almacenamiento para ver qué ocupa espacio, previsualizar qué se eliminará y borrar elementos uno por uno o con «Limpiar todo». Las nuevas descargas y la generación de imágenes o vídeos también se pausan cuando queda poco espacio libre en disco.
- **Estadísticas** — Se añadió la ventana Estadísticas para comparar los modelos, suscripciones y extensiones que usa la gente, así como el rendimiento de los modelos en un día concreto o a lo largo del tiempo. Se abre para quienes deciden participar, lo cual pregunta una sola vez una ventana emergente; al unirte se incluyen tus últimos 30 días. Solo se recopilan cifras de uso —nunca datos personales ni el contenido de chats, código o archivos— y los datos de todos se suman para mostrarse en la aplicación y en una página web pública. Puedes desactivarlo en Configuración → General en cualquier momento; el número de conexiones y la versión de la aplicación se contabilizan independientemente de si participas.
- **Diseño del editor de mensajes** — Se añadieron diseños independientes para el editor de mensajes en PC y teléfono, así como para Nueva tarea y chats. En Configuración → Editor de mensajes, elige entre Uso, Contexto, Hora, Proyecto, Otras conversaciones, PR, Resultados, Programaciones y Studio; cada uno se abre justo encima del editor de mensajes.
- **Modo de ventana independiente** — Se añadieron ventanas independientes para conversaciones, terminal, navegador, Visualizar, Studio y Configuración, incluso en otro monitor. Arrastra una pestaña o el título de un panel hacia fuera para abrirlo y de vuelta para devolverlo; al cerrar la ventana de una terminal separada, la terminal finaliza (#420).
- **Paneles flexibles** — Se añadió la posibilidad de apilar, reordenar y separar paneles como Archivos y Uso entre paneles laterales y vistas divididas arrastrando sus iconos o títulos.
- **Disposición del menú izquierdo** — Se añadió la posibilidad de arrastrar el menú izquierdo de la pantalla principal y «Uso» tanto en PC como en teléfono para reordenarlos, ocultarlos bajo «Más» y volver a sacarlos. Puedes restaurar el orden inicial con «Restablecer la disposición predeterminada» en el menú «Más».
- **Documentos Hangul** — Se añadió la lectura, el rellenado de campos y celdas de tabla, la edición de texto y el guardado de archivos `.hwp` y `.hwpx`. Las copias de distribución son de solo lectura; no se admiten archivos con contraseña ni DRM (#463, #391).
- **Apertura de enlaces a archivos** — Se añadió la opción de elegir si los enlaces a archivos se abren en Mixdog o en tu aplicación predeterminada. Elígelo una vez y los enlaces siguientes se abrirán allí directamente; los archivos ejecutables siguen pidiendo confirmación.
- **Archivos grandes y multimedia** — Se añadió la lectura por partes de PDF de más de 10 páginas, archivos de texto grandes y ZIP según lo que necesite el modelo. Los modelos compatibles también admiten audio y vídeo de menos de 20 MB, y los teléfonos ya pueden enviar todos los tipos de archivo que admite un PC (#538, #354).
- **Bifurcar desde un mensaje** — Se añadió la opción de continuar cualquier mensaje en una nueva sesión con «Bifurcar desde aquí», excepto en chats de bots y salas (#685, #698, thanks @aerosmissive-design).
- **Citar y copiar** — Se añadieron «Citar» y «Copiar sin formato» en el menú del mensaje para citar una respuesta completa o copiar texto sin formato.
- **Razonamiento automático** — Se añadió la evaluación de la dificultad de cada solicitud usando un modelo conectado o tu propia dirección de API como Modelo evaluador (#489).
- **Chats de bots en reposo** — Se añadió el resumen previo de chats de bots inactivos antes de tu siguiente respuesta mediante «Compactar por adelantado en reposo» en Configuración → Bots, activado de forma predeterminada.
- **Eliminar PC guardados** — Se añadió «Olvidar» para quitar PC guardados de la lista de PC en el teléfono. Android oculta las notificaciones de los PC olvidados; iPhone las mantiene silenciosas y en blanco en el Centro de notificaciones (#687).

### Cambios

- Cuando un comando de terminal espera entrada (como `sudo`, contraseñas o `y/n`), ahora aparece sobre el editor de mensajes una tarjeta que explica qué ingresar y por qué para que puedas responder de inmediato. Si no está claro si espera entrada, aparece primero un aviso sobre el editor de mensajes que puedes pulsar para responder.
- Las actualizaciones que incluyen nuevas funciones ahora abren una vez una pequeña ventana emergente con las novedades destacadas.
- Las ventanas emergentes, los campos de entrada, las casillas de verificación y los botones ahora comparten un aspecto uniforme en PC y teléfono.
- Las líneas, tarjetas y listas de comandos ahora muestran en tu idioma lo que hace cada comando en lugar del comando sin procesar. Las solicitudes de aprobación siguen mostrando el comando original.
- Las tarjetas de aprobación ahora preguntan con un lenguaje claro y muestran primero el comando o el contenido. Junto a «Denegar» y «Permitir una vez» aparece como máximo un botón que mantiene el permiso, como «Permitir en esta conversación», según la solicitud; nunca se resalta una acción irreversible.
- Las sesiones en PC ahora se abren en «Una sola pestaña» de forma predeterminada para ahorrar memoria; puedes volver a «Varias pestañas» en Configuración → Pantalla → Pestañas de sesión.
- Las conversaciones reabiertas cargan primero los mensajes visibles, y la aplicación móvil muestra de inmediato tu última conversación local cifrada y la lista de chats mientras se conecta a tu PC.
- En los comandos de larga duración, el agente comprueba su estado de vez en cuando y permanece en silencio si no hay nada que informar. La lista en segundo plano muestra los comandos solo pasados 5 segundos. Cuando termina un comando en segundo plano o un agente, su resultado se informa brevemente una sola vez en la conversación para consumir menos cuota.
- Se ajustaron las salidas largas de comandos, los resultados extensos de búsqueda y las imágenes antiguas para consumir menos cuota conservando los fallos y los totales finales.
- Tras compactar una conversación, los archivos y habilidades en los que estabas trabajando se recargan automáticamente para continuar sin volver a leer lo mismo. También se amplió hasta 10 minutos el tiempo de espera para resumir conversaciones largas, reduciendo las interrupciones durante la compactación.
- Las conversaciones largas ahora siguen funcionando mientras se prepara su resumen, en lugar de detenerse a esperarlo. Si una conversación está cerca del límite propio del modelo, puede esperar brevemente.
- En Contexto, las cifras de tokens por sección se acercan más al uso real cuando es compatible y ya no muestran un signo de aproximación delante de los números; además, se mejoraron el espaciado y la disposición inferior de la ventana de Contexto.
- Se unificó en toda la aplicación la etiqueta «Valor API» para los importes calculados a precio de lista.
- La lista Uso y Configuración → Proveedores ahora comparten un mismo orden personalizado de proveedores; arrastra los nombres de los proveedores para reordenarlos.
- La selección automática de habilidades ahora lee hasta 250 caracteres de la descripción de cada habilidad en lugar de 100 (#570).
- Studio en el teléfono ahora tiene una disposición similar a la de una conversación, con las herramientas de tamaño, selección y limpieza en la parte superior, y muestra las imágenes grandes nítidas en lugar de borrosas.
- El menú de ramas de «Nueva tarea» ahora incluye la casilla «Nuevo worktree» para crear un worktree con un nombre legible de dos palabras —compartido por la conversación y sus agentes— solo cuando está marcada o se solicita, manteniendo plegados los worktrees sin uso.
- La limpieza de worktrees ahora tiene en cuenta cuándo se usó por última vez cada carpeta, permite eliminar varios worktrees a la vez en Configuración → Worktrees y omite los que siguen en uso.
- Las respuestas en transmisión ahora se deslizan hacia arriba con suavidad mientras las palabras nuevas aparecen gradualmente, las animaciones repetitivas como los indicadores de carga se mueven de forma fluida y las filas de herramientas se abren y cierran de una sola vez.
- Los mensajes ahora muestran la hora de envío junto a sus botones al pasar el cursor por encima, y siempre en teléfonos.

### Correcciones de errores

- Se corrigió que escribir en el editor de mensajes se sintiera lento en la vista dividida y mientras había una respuesta en curso, incluida la entrada en coreano y japonés.
- Se corrigió que durante trabajos largos los pasos completados no se marcaran en la lista de tareas a medida que terminaban y que los pasos terminados por un agente pudieran informarse como pendientes; ahora la lista refleja el progreso real.
- Se corrigió que el indicador de finalización del agente desapareciera y volviera a aparecer.
- Se corrigió que Visualizar no se abriera después de llevar la aplicación abierta durante mucho tiempo.
- Se corrigió que permanecieran recuerdos de conversaciones eliminadas, que aparecieran valores sensibles en la salida y que el comportamiento fuera inconsistente al editar documentos repetidamente o usar pestañas de terminal compartidas (#702).
- Se corrigió que cerrar o actualizar la aplicación descartara los mensajes en espera en la cola y pausara un objetivo activo; ahora ambos continúan tras reiniciar (#705).
- Se corrigió que los mensajes devueltos al editor de mensajes perdieran adjuntos con el mismo nombre o mezclaran detalles de imagen en el texto.
- Se corrigió que en conversaciones largas el panel Cambios mostrara «Este archivo es demasiado grande para mostrarlo aquí.» incluso para archivos pequeños recién modificados.
- Se corrigió que apareciera y desapareciera brevemente una entrada de 0.0% en la lista Contexto, dejando un espacio en blanco.
- Se corrigió que los elementos creados, editados o eliminados en Bots, Proyectos, Programaciones, Webhooks o Habilidades en el teléfono no aparecieran en el PC (y viceversa) hasta volver a abrir la vista; los cambios ahora aparecen al instante.
- Se corrigió que las listas desplegables del navegador integrado no se abrieran o no permitieran seleccionar elementos, que las direcciones `localhost` o IP escritas en la barra de direcciones fallaran al abrirse por `https`, y que la pantalla del teléfono fuera a tirones en conexiones lentas o mantuviera la página anterior al cambiar de pestaña.
- Se corrigió que las conversaciones se detuvieran con un error tras cambiar de proveedor, cuenta o modelo a mitad del chat.
- Se corrigió que las claves de OpenAI API de organizaciones no verificadas fallaran con modelos de razonamiento, y que los proveedores personalizados con el punto de conexión compatible con OpenAI de Google fallaran en cuanto un modelo Gemini usaba una herramienta.
- Se corrigió el cálculo erróneo de algunos importes de Valor API, como búsquedas web, entrada de audio, modo rápido, solicitudes largas de Grok Fast e imágenes creadas con una suscripción de ChatGPT. Los importes pasados que el registro confirma como erróneos, como búsquedas web contadas dos veces o una tarifa incorrecta, también se corrigen una sola vez.
- Se corrigió que las teclas de la terminal fueran ilegibles en el tema claro del teléfono y que el tema oscuro no se aplicara al editor de mensajes móvil.
- Se corrigió que la posición de lectura saltara al redimensionar la ventana, al enviar un mensaje, al iniciar o finalizar una herramienta o al terminar un turno, y que el texto siguiera moviéndose tras desplazarse ligeramente hacia arriba durante una respuesta.
- Se corrigió que el lado derecho de la lista de sesiones quedara recortado en una ventana estrecha.
- Se corrigió que Google Antigravity bloqueara los modelos Gemini durante hasta varios días después de restablecerse el límite de uso (#700).
- Se corrigió que Nueva tarea rechazara el primer mensaje indicando que no había ningún modelo seleccionado aunque se mostrara uno cuando no había un Modelo principal guardado.
- Se corrigió que Claude Opus 5.6 ofreciera un modo Fast no compatible; las solicitudes rechazadas por modo Fast ahora se reintentan a velocidad estándar (#696).
- Se corrigió que aparecieran huecos en blanco en lugar de la rama o los archivos sobre el editor de mensajes móvil al volver a la aplicación; las lecturas interrumpidas por una pérdida de conexión ahora se reintentan en lugar de mostrar fallos.
- Se corrigió que Visualizar en teléfonos no se abriera mientras el PC calcula cambios, que cubriera otro panel lateral abierto al terminar una respuesta o que no mostrara imagen ni versión en la tarjeta de Visualizar en las conversaciones móviles.
- Se corrigió que no se pudiera cambiar «Vista predeterminada de Markdown» en Configuración → General en el teléfono.
- Se corrigió que una terminal situada al final se desplazara hacia arriba al cambiar su tamaño o el zoom, y que el texto escrito se superpusiera a la ruta de la carpeta al principio de la línea en Windows tras mover una terminal a un espacio más estrecho o cambiar su ancho.
- Se corrigieron cierres inesperados en Windows tras un procesamiento prolongado de imágenes (#699) y que el proceso en segundo plano se cerrara cuando Windows denegaba memoria para un nuevo hilo.
- Se corrigió un cierre inesperado al iniciar en macOS 15 en el proceso en segundo plano y que las respuestas ignoraran el idioma preferido de macOS, incluso al abrir la aplicación desde el Dock (#695).
- Se corrigió que Programaciones no mostrara la próxima hora de ejecución de una programación recién guardada, que las horas de commit en el historial de Control de código fuente aparecieran siempre en inglés y que las partículas coreanas no concordaran con la pronunciación del nombre inglés anterior.
- Se corrigió que los comandos `gh api` de solo lectura redirigidos por tubería a otro programa pidieran aprobación de eliminación (#697).
- Se corrigió que los documentos de Word creados a partir de HTML dejaran un PDF de verificación en la misma carpeta y que los documentos editados guardados con otro nombre dejaran allí una copia de trabajo (#338).
- Se corrigió que los agentes que trabajan en una copia separada del proyecto no arrancaran si no se podían instalar sus dependencias.
- Se corrigió que los agentes ya finalizados impidieran eliminar un worktree.
- Se corrigió que el puntero del ratón fuera a tirones cuando Computer Use estaba activo y el procesador estaba al máximo.
- Se corrigió que la tasa de aciertos de caché mostrara 100 % incluso cuando parte del prompt no procedía de la caché.
- Se corrigió que, al llegar un resultado en segundo plano, se volviera a solicitar una respuesta ya terminada o esta acabara en un solo punto.
- Se corrigió que los modelos ocultos en Gestión de modelos siguieran apareciendo en los selectores de modelo del panel Workflows (#710, thanks @Clyde0909).
- Se corrigió que la siguiente aprobación se cancelara con un error de almacenamiento anterior después de que el almacenamiento se hubiera recuperado (#707, thanks @22nsuk).

## v1.5.9 - 2026-12-24

Esta versión te permite iniciar sesión en sitios web dentro de la aplicación mientras trabaja un agente, mantiene estables los chats y paneles a medida que llega el contenido y abre páginas grandes en teléfonos en alrededor de un segundo.

### Nuevas funciones

- **Iniciar sesión dentro de la aplicación** — Se añadió el inicio de sesión desde el panel del navegador de la aplicación cuando un agente lo solicita: inicia sesión en la página y pulsa Listo para continuar, elige una cuenta guardada o escríbela en la tarjeta, o termínalo desde un teléfono o para un PC conectado de forma remota (#680).
- **Lista de mensajes** — Se añadió una lista junto a los chats de escritorio que muestra tus mensajes. Haz clic en uno para saltar hasta él, o pulsa `Alt+Up`/`Alt+Down` (`Cmd+Option+Up`/`Cmd+Option+Down` en macOS) (#600).
- **Nombrar nuevas tareas** — Se añadió la posibilidad de poner nombre a una Nueva tarea antes de su primer mensaje, desde el menú de pestaña o el encabezado en escritorio y teléfonos (#671, #674, thanks @Lahai-Roi).
- **Edición del harness con Mixy** — Se añadió la opción de pedir a Mixy que lea y edite las instrucciones de Configuración del harness, así como las propias instrucciones y la personalidad de Mixy (#673).
- **Listas de modelos en vivo** — Se añadió la actualización automática de la lista de modelos para que los nuevos aparezcan en los selectores abiertos sin reiniciar.

### Cambios

- Las sesiones de tareas iniciadas por un bot informan una sola vez, cuando terminan todos los comandos en segundo plano de esa solicitud (#640, #681).
- La lista de tareas ahora incluye solo los pasos necesarios para la solicitud actual, con un máximo de 12.
- La creación de imágenes, vídeos, voz y música sigue en marcha cuando envías otro mensaje; el resultado aparece en el chat al terminar.
- Las páginas grandes y visualizaciones en teléfonos muestran primero el inicio mientras cargan el resto (5 MB en 4 Mbps: ~0.5 s en lugar de 9 s).
- La aplicación móvil abre de inmediato su página guardada, muestra la conversación antes que la lista de chats y carga menos archivos para la primera pantalla.
- La aplicación móvil cambia a una versión nueva solo cuando tocas Actualizar, en lugar de recargarse sola.
- Ver la pantalla de tu PC o el navegador integrado desde un teléfono se mantiene al día en conexiones lentas y se detiene al salir.
- Las aprobaciones, la escritura y Detener siguen respondiendo en teléfonos mientras se transfieren archivos grandes.
- Las respuestas largas, la escritura, el cambio de chat y el arrastre de divisores redibujan menos para ofrecer una pantalla más fluida.
- Las ejecuciones con varios agentes consumen menos tiempo de procesador y evitan redibujar cada segundo conversaciones largas enteras o las listas de agentes y comandos.
- Tras 30 segundos sin actividad, el estado del chat muestra «Sigue pensando» en lugar de «Sin respuesta nueva».
- Las respuestas sin herramientas muestran solo la hora y Copiar. También se quitaron los marcos de fondo de los botones de icono en tarjetas de objetivos, emparejamiento móvil, puertos del servidor y Studio.
- Cuando «Inicio de sesión automático» está desactivado, los agentes preguntan primero en lugar de usar cuentas guardadas por su cuenta.
- La importación automática de Chrome ya no sobrescribe los inicios de sesión que hiciste en la aplicación.
- «Acceso al PC», que permite gestionar las confirmaciones de administrador desde un teléfono, ya no puede activarse por primera vez. Los PC que ya lo tienen activado siguen funcionando.
- El panel Uso muestra primero la cuenta en uso (#686).
- Las conexiones desde el teléfono que empiezan a través de un servidor de retransmisión cambian automáticamente a una conexión directa en cuanto está disponible.
- Studio cuenta los trabajos simultáneos por separado para cada proveedor: hasta 10 en Dreamina, 8 en OpenAI, Gemini, xAI y NanoGPT, y 4 en el resto.
- En los chats de bots, las opciones de copiar, cancelar, «Enviar ahora» y la hora aparecen ahora en una sola línea debajo del mensaje que enviaste, y se dejó de mostrar el nombre del dispositivo emisor en todas las conversaciones.
- Las conversaciones solo redibujan las líneas que cambian mientras llega una respuesta o se ejecuta una herramienta, de modo que las conversaciones largas pesan menos en la aplicación.
- Las visualizaciones en movimiento se dibujan aparte de la ventana de la aplicación para que escribir junto a una ya no dé tirones.

### Correcciones de errores

- Los chats, la barra lateral, los títulos de pestaña, las vistas previas de archivos, Cambios y la configuración saltaban al llegar contenido o al redimensionar paneles.
- Al deshacer y volver a rehacer en el editor de archivos se corrompía un archivo tras recargarlo desde el disco con otros saltos de línea.
- El texto del cuadro de mensaje temblaba de arriba abajo al escribir en coreano (#679).
- El uso de OAuth se quedaba bloqueado al completar costes faltantes y mostraba límites de proveedor obsoletos. Los errores ahora muestran un mensaje con Reintentar en lugar de quedarse cargando.
- El PC entraba en suspensión mientras había trabajo en curso y la barra de tareas no parpadeaba al terminar una respuesta en segundo plano.
- El navegador integrado congelaba la aplicación en páginas con salida de consola sin fin y se cerraba inesperadamente al cerrar una pestaña o ventana emergente (#672, #676).
- El selector de host de la barra de título en macOS quedaba detrás de los botones de la ventana (#677).
- Los teléfonos plegables desplegados mantenían el diseño de teléfono y perdían la barra lateral guardada (#670).
- Se mostraban notificaciones duplicadas cuando una tarea terminaba una solicitud procedente de otra sesión (#675).
- Los mensajes de progreso escritos entre llamadas a herramientas en Claude Opus 5.5 y 5.6, así como las respuestas a mensajes enviados mientras Mixdog trabajaba, quedaban ocultos en lugar de aparecer en la conversación. Ahora se muestran durante el turno, al terminar, al volver a abrir el chat y al copiar una respuesta.
- Los modelos mencionaban repetidamente en sus respuestas el recordatorio automático de la lista de tareas mientras trabajaban.
- Los agentes externos (ACP) se quedaban bloqueados ante un mensaje enviado al final de un turno y cerraban las tarjetas de herramientas sin guardarlas (#670).
- Los comandos `gh` que comentan, revisan, fusionan o eliminan en GitHub omitían las comprobaciones de aprobación, incluso entre comillas o caracteres de escape (#670).
- Guardar y buscar recuerdos agotaba el tiempo de espera mientras el modelo de memoria local estaba ocupado.
- El nombre de un chat establecido durante su primera respuesta quedaba sobrescrito por el título automático (#670).
- La compactación aplicaba un resumen obsoleto tras iniciarse un nuevo turno o fallaba con un mensaje muy grande (#670).
- El cambio a un modelo de respaldo se quedaba bloqueado cuando una cuenta había agotado su cuota y otra tenía la sesión cerrada (#670).
- La cancelación de un comando en segundo plano figuraba como confirmada antes de que el comando terminara realmente (#670).
- Las llamadas a herramientas MCP agotaban el tiempo de espera en un PC ocupado incluso después de llegar la respuesta.
- Los objetivos se detenían en lugar de avanzar cuando terminaba un comando en segundo plano tras deshacer.
- Los gráficos y diagramas aparecían en blanco en las pestañas Visualizar en teléfonos, y las páginas incrustadas dentro de otra mostraban «Unauthorized.».
- Una versión antigua de la aplicación móvil se quedaba bloqueada en la pantalla de carga.
- Al volver a la aplicación móvil, la carga tardaba demasiado o la conexión se reiniciaba al ponerse al día; ahora obtiene solo el estado más reciente y lo muestra mucho antes.
- La aplicación de escritorio se congelaba brevemente cuando el disco iba lento.
- «Esperando a agentes» contaba las solicitudes de seguimiento como agentes adicionales o permanecía tras un reinicio. También se corrigieron las etiquetas de estado de agentes que saltaban de línea y el parpadeo de la barra de desplazamiento del selector de modelos.
- Antigravity llenaba el disco con un nuevo archivo de sesión cada vez que se leía su lista de modelos; los archivos sobrantes se limpian en segundo plano (#682).
- Modelos habituales como GPT-6-Luna y GPT-6.1-Terra faltaban en la lista de modelos de OpenAI API una vez que se lanzaron sus versiones Healthcare (#683).
- El proceso en segundo plano se cerraba e interrumpía todas las tareas en curso cuando el disco estaba lleno. Si se agota el espacio al guardar, un archivo abierto en el editor o una visualización en restauración conserva su contenido anterior en lugar de dañarse.
- Aparecía la ventana «Es necesario recuperar la aplicación» mientras la aplicación funcionaba con normalidad cuando una página en Visualizar iba lenta.
- Los botones Cancelar y Enviar ahora bajo los mensajes en espera aparecían desalineados. También se corrigió el tirón de la barra lateral móvil al cerrarse.
- Se cerró una brecha que podía permitir leer contraseñas guardadas desde una ruta externa a la aplicación.
- Google rechazaba el inicio de sesión en el navegador integrado.
- Al importar desde Chrome se omitían algunos inicios de sesión. Tras actualizar, pulsa Importar una vez.
- No se encontraban los inicios de sesión guardados para direcciones que empiezan por `www.`.
- Faltaban los iconos de sitios como Google, Naver y Notion.
- Las imágenes de vista previa de páginas web y visualizaciones aparecían en blanco.
- En Android se ignoraba el primer toque justo después de abrir un panel lateral.
- «Cancelación no confirmada» permanecía visible tras cancelar un agente (#684).
- Los botones laterales del ratón pulsados fuera de la ventana cambiaban de chat.
- Las páginas de visualización que no estabas mirando consumían memoria y recursos del PC; ahora se descargan tras unos 10 segundos y vuelven al mismo punto conservando el texto escrito.
- Al iniciar un nuevo chat, un agente podía desconocer los archivos modificados en el repositorio.
- En la aplicación para iPhone, tocar una notificación no abría su chat y sus botones Permitir y Denegar no hacían nada.
- La compactación automática se desactivaba durante tareas largas que solo leen y buscan sin editar archivos.
- En Uso, el valor estimado del 1 % de un plan y el total convertido a partir de él podían quedar demasiado bajos tras un único paso pequeño; ahora ambos se calculan con el uso de todo el periodo.
- `mixdog exec` terminaba con la respuesta anterior en lugar de esperar a que finalizara un comando en segundo plano; ahora la respuesta posterior se devuelve como respuesta final.
- Las rutas de Windows en las respuestas (como `C:\Users\me\.config`) perdían barras invertidas o no se abrían al hacer clic, incluidas las carpetas con espacios.
- Por seguridad, las direcciones de carpetas compartidas (como `\\server\share`) que aparecen en las respuestas ya no se contactan automáticamente; solo se abren al hacer clic en ellas.
- Con un aspecto claro sobre un tema oscuro, los enlaces, el código, el estado y el recuento de líneas cambiadas resultaban difíciles de leer. Ahora también se leen con claridad las etiquetas «Nuevo» y de versión en las vistas previas.
- Los avisos de advertencia y error carecían de fondo sobre una imagen de aspecto. Además, con un tema claro la imagen de aspecto aparece también en Windows 10, versiones anteriores de Windows 11, macOS y Linux.
- El dictado por voz en la aplicación para Android ya no corta el final de la grabación. Ahora empieza a grabar en el momento en que el dedo toca el botón para que la primera palabra se corte menos, la música se pausa al grabar y, si entra una llamada o sales de la aplicación, lo dicho hasta ese momento sigue transcribiéndose.
- En una ventana estrecha o en el teléfono, la lista de comandos en ejecución sobre el cuadro de mensaje dividía los comandos largos en dos líneas y juntaba los elementos contiguos; ahora cada comando ocupa una sola línea.
- Al compactar una conversación, especialmente en agentes que habían leído muchos archivos, el contenido anterior podía desaparecer sin que se escribiera un resumen.
- Justo después de enviar un mensaje, o cuando llegaba el informe de un subagente mientras se escribía una respuesta, la conversación subía y volvía a bajar.
- Tener una pestaña de Studio abierta en segundo plano hacía que escribir y hacer clic fuera lento, y la creación de miniaturas mantenía las imágenes originales en memoria.
- La terminal se quedaba en blanco tras un restablecimiento gráfico; ahora conserva su texto y sigue funcionando.
- `Ctrl+W` y `Ctrl+Q` cerraban la conversación visible cuando las pestañas de sesión estaban configuradas en «Una sola pestaña».
- Las respuestas a tarjetas de preguntas situadas muy arriba en una conversación larga aparecían con retraso en lugar de al instante.
- Las líneas de traspaso entre agentes aparecían en la fila equivocada después de enviar un mensaje mientras trabajaba un agente.
- Los trabajos de Dreamina fallaban si fallaba la descarga de una imagen terminada; ahora vuelven a descargarla sin cobrar de nuevo, indican por qué se rechazó un trabajo y permiten la cancelación en lote.
- La conversación caía de golpe cuando terminaba o se detenía una respuesta, o cuando un bot continuaba con otro mensaje.
- Las líneas de herramientas desaparecían y volvían a aparecer, haciendo que la conversación saltara.
- El contador de las líneas de herramientas temblaba de arriba abajo cada vez que se ejecutaba una herramienta.
- Los enlaces, las tablas y el código volvían a mostrarse por un instante como texto sin formato mientras llegaba una respuesta.
- La aplicación se detenía un momento al abrir una conversación con una respuesta larga.
- Una página de inicio de sesión se quedaba igual tras importar inicios de sesión desde Chrome; ahora vuelve a abrir la página a la que ibas.
- Las terminales y los comandos no se iniciaban en Windows mientras ya estaba en ejecución PowerShell 7 de Microsoft Store (#689).
- El objetivo se pausaba al enviar con «Enviar ahora» un mensaje en espera mientras había una tarea en curso (#691).
- Una sesión que esperaba a un agente se quedaba detenida en lugar de continuar su trabajo cuando este terminaba (#688).

## v1.5.8 - 2026-12-20

El harness de agentes mejorado de Mixdog permite personalizar todos sus prompts en Configuración y reutiliza más texto almacenado para aumentar la tasa de aciertos de la caché de prompts.

### Nuevas funciones

- **Prompt del sistema** — Se añadió Configuración › Configuración del harness para editar y reordenar reglas del sistema, añadir o eliminar las tuyas, elegir el idioma de respuesta y previsualizar el prompt completo.
- **Instrucciones por rol** — Se añadieron editores para las reglas de Lead y los bots y las de los subagentes. También puedes editar los prompts de Estilo de salida y Modo de delegación.
- **Instrucciones del modelo** — Se añadieron reglas por proveedor, modelo, rol e idioma de respuesta, con una vista previa de los modelos que cumplen los criterios.
- **Uso de herramientas** — Configuración del harness incluye interruptores para cada herramienta. Elige por tipo de sesión qué herramientas se cargan al iniciar un chat o bajo demanda.
- **Compactación en segundo plano** — Se añadió un interruptor en Configuración › Contexto › Compactación. Está activado de forma predeterminada y prepara un resumen antes de que la conversación alcance el límite.
- **Límites visibles** — Se añadió un menú al panel Uso de la barra lateral para ocultar límites individuales de cada proveedor (#644).

### Cambios

- Los subagentes de Codex con el mismo rol en una conversación pueden reutilizar el mismo prefijo del prompt almacenado en caché.
- El cambio automático de modelo mantiene el modelo alternativo disponible mientras su caché de prompts siga siendo válida, aunque se restablezca la cuota del principal.
- La compactación reutiliza prompts en caché para los resúmenes en segundo plano, conserva las solicitudes recientes y los resultados de comprobaciones y omite el aviso adicional en el chat.
- En Workflows puedes editar las instrucciones y la personalidad de los agentes integrados junto con sus modelos. Para los archivos de instrucciones del proyecto o la carpeta personal, usa Configuración › Forma de trabajo.
- La configuración inicial ofrece instalar Git si es necesario y muestra «Comprobando…» en vez de «Conectado» hasta que Mixdog lee las credenciales de cada proveedor.
- El dictado usa tu idioma y la detección de voz de Silero para distinguir respuestas breves del ruido de fondo. En Android ya importa correctamente grabaciones WAV.
- La sugerencia del siguiente mensaje desaparece al escribir y vuelve al vaciar el cuadro de mensaje. En el móvil, desliza el dedo hacia la derecha sobre el cuadro para aceptarla.
- Las sugerencias ocupan una línea, sin la etiqueta `Tab`. Se omiten al inicio y tras respuestas fallidas o interrumpidas. Mixdog descarta preguntas, elogios y sugerencias demasiado largas.
- «Confirmar respuestas a preguntas» y «Sugerir el siguiente mensaje» ahora están en Configuración › General en lugar de Configuración › Pantalla.
- «Pensando» se oculta al ejecutar herramientas o mostrar otro estado. El tiempo y los tokens aparecen tras dos segundos; el tiempo de trabajo excluye la espera de respuestas o aprobaciones.
- La estimación de tokens incluye texto, argumentos de herramientas y razonamiento a medida que llegan, sin duplicar respuestas al reintentar. Nunca disminuye durante el turno y se reinicia tras la compactación.
- Con muchos chats abiertos, Mixdog ahorra memoria al liberar la mayoría de los chats que no estás viendo tras un minuto en vez de diez.
- Mixdog reduce las escrituras en disco: omite listas de chats y cookies sin cambios, agrupa actualizaciones del índice de búsqueda y evita copias al rastrear cambios.
- Uso muestra tablas más sencillas en ordenadores y teléfonos, un resumen de 2×2 en teléfonos e iconos redondos de los proveedores en la barra lateral.
- Se eliminó el desenfoque de fondo para agilizar el desplazamiento en chats móviles. Los botones de mensaje son más pequeños y los paneles se cierran desde donde los sueltas (#645).

### Correcciones de errores

- Doctor indicaba que la base de datos de memoria funcionaba estando detenida o que faltaba Git sin comprobarlo. El terminal ahora avisa si hay una comprobación en curso.
- Doctor abría la página de configuración equivocada al reparar modelos locales. Ahora abre la del modelo local integrado.
- Se corrigió un fallo que impedía iniciar la base de datos de memoria en Arch Linux o en sistemas con configuración regional rusa (#642, #643).
- Tras un commit, quedaba un espacio en blanco o desaparecía el botón de Git sobre el cuadro de mensaje.
- Las llamadas a herramientas y los mensajes posteriores aparecían antes que el texto de respuesta que los precedía.
- Los pasos en segundo plano mostraban «Tool» en vez de su nombre al terminar. Las herramientas ocultas, como las preguntas, ya no avisan al terminar, ni en chats anteriores.
- Los títulos de conversación podían terminar a mitad de un carácter si la generación se interrumpía. Mixdog ahora prueba el siguiente modelo configurado.
- Al reconectar el teléfono o volver a la aplicación, se repetían las respuestas o se perdía la posición de lectura. Ahora la conversación se actualiza de una vez.
- Buscar dejaba las coincidencias fuera de la vista en respuestas largas. Ahora centra el texto encontrado (#648).
- El ordenador seguía capturando la pantalla después de dejar de compartirla a distancia (#660).
- El envío de mensajes desde el teléfono a través del servidor de retransmisión se bloqueaba cuando el ordenador se reconectaba (#659).
- Antigravity ACP rechazaba llamadas válidas a herramientas después de una cancelación o reconexión (#615, #619, thanks @oneulddu).
- Antigravity se cerraba mientras una herramienta seguía ejecutándose en segundo plano (#616).
- Antigravity CLI guardaba los tokens de inicio de sesión en el llavero de inicio de sesión de macOS en lugar de en archivos separados (#617).
- Al reanudar la sesión, un aviso hacía creer al modelo que los agentes de Mixdog y las tareas en segundo plano se habían reiniciado junto con Antigravity (#620).
- Deshacer no permitía quitar únicamente el mensaje seleccionado de la cola de un agente ocupado (#579, thanks @22nsuk).
- Al reanudar su trabajo, los subagentes cargaban todas las herramientas a la vez en lugar de seguir cargándolas bajo demanda (#581, thanks @jiisq).
- Tras una respuesta parcial, Reintentar mostraba la instrucción automática para continuar como si fuera un mensaje tuyo.
- Las preguntas y solicitudes de aprobación nuevas capturaban el foco del teclado o desplazaban el chat al final mientras leías mensajes anteriores.
- Las sesiones de bots ignoraban la configuración de contexto del modelo o los cambios en `AGENT.md` y otras instrucciones (#638, #587).
- La lista de webhooks aparecía vacía hasta abrir Proyectos, y las tareas programadas o iniciadas por webhooks no devolvían sus resultados al bot (#614, #629).
- Los tiempos de espera agotados durante la compactación se mostraban como desbordamientos del contexto (#583).
- Mientras se esperaba el resumen en segundo plano, el estado mostraba una frase aleatoria en vez de «Compactando conversación».
- El indicador de uso del contexto subía y bajaba tras la compactación.
- Si la solicitud de resumen en caché no estaba disponible, la respuesta se interrumpía por un error de compactación en lugar de reintentarla sin caché (#661, thanks @Lahai-Roi).
- En Windows, los comandos podían ejecutarse y modificar archivos incluso después de agotar el tiempo de espera al iniciarse (#663, thanks @Lahai-Roi).
- En Windows, fallaba la integración de cambios de agentes aislados en proyectos con enlaces simbólicos a archivos bajo control de versiones (#665, thanks @Lahai-Roi).
- En la aplicación móvil, las solicitudes en curso podían fallar si cambiabas de aplicación justo al perder la conexión (#667).
- En tabletas y móviles plegables abiertos, Intro enviaba el mensaje en vez de insertar un salto de línea y Atrás cerraba la aplicación en vez de la pantalla actual (#668).

## v1.5.7 - 2026-12-17

Esta versión añade la limpieza manual y automática de puntos de control, hace más fiables las conversaciones largas en Antigravity ACP y elimina el espacio adicional sobre el cuadro de mensajes en móviles.

### Nuevas funciones

- **Puntos de control del proyecto** — Se añadieron el uso de almacenamiento y «Borrar todos los puntos de control» en Configuración del proyecto › Puntos de control. Borrar los puntos de control deja intactos los archivos, las conversaciones y el historial de Git (#589).
- **Limpieza automática** — Se añadió «Limpiar puntos de control al eliminar sesiones automáticamente» en Configuración › General › Sesiones. Está activada de forma predeterminada y conserva los puntos de control que usan otras sesiones.

### Cambios

- Se cambiaron los perfiles nuevos para archivar las sesiones tras 7 días de inactividad y eliminarlas 30 días después de archivarlas. La configuración existente se mantiene sin cambios.
- Se cambió `session` `send` en los chats de bots para aceptar `notify: false`. Úsalo para omitir el aviso automático de finalización cuando la otra sesión responda directamente (#590).
- Se cambió cómo eligen modelo los agentes. Configurar solo el esfuerzo de razonamiento conserva el modelo del rol y sus modelos de respaldo. Indicar un modelo concreto usa únicamente ese modelo.
- Se cambió el entorno de ejecución de memoria en Windows para incluir un archivo `vector.dll` firmado (#602).

### Correcciones de errores

- Se corrigió que Antigravity ACP marcara un turno como completado cuando el modelo imprimía llamadas a herramientas y resultados sin llegar a ejecutar las herramientas (#598).
- Se corrigió que Antigravity ACP reintentara solicitudes demasiado grandes tras la compactación o usara un límite de solicitud incorrecto después de cambiar de modelo (#599).
- Se corrigió que Antigravity ACP informara de un cambio correcto en el esfuerzo de razonamiento cuando el nivel solicitado no había surtido efecto.
- Se corrigió que la limpieza de puntos de control interfiriera con el trabajo activo o eliminara datos que aún eran necesarios para Deshacer tras un reinicio.
- Se corrigió que los agentes ignoraran en silencio un directorio de trabajo en conflicto dentro de un worktree administrado. Ahora Mixdog informa del conflicto antes de que se inicie el agente (#569).
- Se corrigió que un agente reanudado con un modelo de respaldo volviera brevemente al modelo original mientras su cuota seguía agotada.
- Se corrigió que la barra de estado quedara demasiado separada por encima del cuadro de mensajes en móviles y desplazara la conversación al cerrarse (#603, #610, thanks @Lahai-Roi).
- Se corrigió que los elementos de la barra lateral derecha saltaran al actualizarse Contexto durante una respuesta.
- Se corrigió que los tokens OAuth de Anthropic recién renovados se perdieran en ocasiones cuando dos procesos guardaban credenciales al mismo tiempo (#604).
- Se corrigió que la supervisión del cursor en Windows se detuviera al cerrarse el proceso auxiliar de entrada con privilegios elevados.
- Se corrigió una actualización del relay que impedía a los usuarios conectarse a la app web de forma remota (#597).

## v1.5.6 - 2026-12-16

Esta versión añade soporte para varias cuentas en Antigravity ACP, incorpora el modo GPT-6.3 Persistent y facilita la navegación en conversaciones largas.

### Nuevas funciones

- **Cuentas de Antigravity ACP** — Se añadieron varias cuentas de Google, seguimiento de uso por cuenta y dos modos de cambio automático: «Cambiar al llegar al límite» y «Más margen primero» (#512).
- **Selección de cuenta** — Se añadieron la selección de cuenta por modelo y límites de uso por cuenta. Cuando una cuenta fijada o elegida manualmente alcanza su límite, el trabajo se detiene ahí en lugar de cambiar de cuenta.
- **Modo GPT-6.3 Persistent** — Se añadieron el nivel de razonamiento ∞ y `/persistent` para la API de OpenAI y los modelos compatibles de suscripción de ChatGPT (#563).
- **Cambio automático de respaldo** — Se añadió el traspaso automático a un modelo de respaldo cuando un agente ACP alcanza su cuota a mitad de una tarea. Las sesiones nuevas también usan el respaldo hasta que se restablezca la cuota (#510).
- **Gestión de modelos** — Se añadieron favoritos y controles de visibilidad para modelos ACP, además de cuatro niveles de razonamiento para DeepSeek (#545, #532, thanks @Lahai-Roi).
- **Selección de modelo para agentes** — Se añadió la posibilidad de indicar un modelo en el chat para que el agente siga usándolo hasta que pidas otro.
- **Búsqueda en conversaciones y marcas de tiempo** — Se añadió `Ctrl+F` (`Cmd+F` en macOS) para buscar en los mensajes cargados, además de marcas de tiempo y botones «Copiar» en escritorio y teléfonos (#532, #546, #560, thanks @Lahai-Roi).
- **Menú de envío** — Se añadieron «Insertar ahora» y «Ejecutar tras esta tarea» al mantener pulsado o hacer clic derecho en Enviar durante una respuesta.
- **Temas de color** — Se añadieron 15 temas para los modos claro y oscuro, junto con el ajuste `reply-bold` para elegir el color del texto en negrita en las respuestas (#561).
- **Enlaces de sesión** — Se añadió Copiar › Enlace de la sesión para abrir conversaciones desde otras apps mediante `mixdog://session/<id>`, incluida la AppImage de Linux (#519).
- **Visuales de subagentes** — Se añadieron tarjetas en la conversación principal para volver a abrir los visuales creados por subagentes.
- **Dictado** — Se añadieron un vocabulario para nombres y términos técnicos, una forma de onda en el botón Enviar y un botón aparte «Descartar grabación» (#551).
- **Configuración desde el chat** — Se añadieron controles desde el chat para notificaciones, vocabulario de dictado, vista de inicio, pestañas de sesión, sugerencias del siguiente mensaje, historial de desplazamiento de la terminal y limpieza automática.
- **Gestión de tareas** — Se añadieron programaciones cron personalizadas, limpieza automática de comandos y agentes terminados, y una opción para ejecutar habilidades solo cuando se soliciten explícitamente (#530, #547, #335, #534).
- **Generación de medios** — Se añadieron controles de escalado para Dreamina CLI 1.5.2 y generación de imágenes con fondo transparente mediante la API de Nano Banana 3.

### Cambios

- Se cambiaron los agentes para usar Explore en investigaciones amplias y leer solo el contexto que aún necesiten. Las búsquedas extensas ahora muestran una muestra por archivo junto con los números de línea coincidentes.
- Se ajustaron las instrucciones de los agentes para hacerlas más concisas, se activó la edición por líneas en los modelos compatibles y se extendió el caché de prompts de Claude de una hora a los subagentes.
- Se cambiaron los agentes para ejecutar Git y `gh` mediante la shell y gestionar los worktrees con `worktree`. Inicia sesión en GitHub en tu PC con `gh auth login`.
- Se cambió la coincidencia de herramientas en los hooks: sustituye `git` y `github` por `shell` o `worktree`. Desactivar Git en los ajustes no bloquea los comandos Git ni `gh` ejecutados en la shell.
- Se ajustaron el inicio y el cambio de sesión para que las conversaciones se abran antes y los chats largos y vistas inactivas consuman menos memoria.
- Se ajustó el tamaño de fuente predeterminado de las respuestas y el editor de mensajes a 15px. Las respuestas en streaming y las tarjetas de herramientas mantienen tu posición de lectura al crecer y muestran el conteo de herramientas en directo.
- Se cambió el panel lateral para separar la lista de archivos de los diffs individuales y pedir confirmación antes de abrir archivos en apps externas.
- Se cambió la forma de mostrar la velocidad de salida y se separó el uso de resúmenes del uso del chat. `/doctor` ahora comprueba el modelo y la cuenta actuales y marca las comprobaciones que no pudo ejecutar.
- Se cambiaron la generación de títulos de sesión y las comprobaciones programadas de Maintainer para pasar a tu modelo de respaldo configurado cuando el modelo principal alcanza su cuota.
- Se cambió la selección de medios «Auto» para reutilizar el último generador usado en cada tipo de medio, salvo que haya uno fijado. Si falla la eliminación del fondo, recibes igualmente la imagen generada junto con el motivo.
- Se ajustaron las transferencias en el teléfono para enviar archivos más rápido y reanudar descargas y reproducción multimedia interrumpidas tras reconectar.

### Correcciones de errores

- Se corrigió que Deshacer eliminara archivos tras un cambio solo de mayúsculas y minúsculas en carpetas que no distinguen entre ellas. Ahora Deshacer deja el archivo intacto y explica el motivo.
- Se corrigió que las reanudaciones programadas manualmente no se ejecutaran con la reanudación automática desactivada. También se corrigió que los controles del teléfono programaran, cancelaran o continuaran en otro modelo en el chat equivocado.
- Se corrigió que la memoria y la búsqueda quedaran no disponibles tras una parada inesperada de su base de datos.
- Se corrigió que el análisis de código no recogiera las ediciones sin guardar del editor activo tras reconectar.
- Se corrigieron bloqueos de la app, cambios de sesión atascados y pestañas que mostraban la conversación anterior mientras se ejecutaban varios agentes (#564).
- Se corrigieron huecos en blanco y pérdida de la posición de desplazamiento al recorrer rápido chats largos. También se corrigió que el editor de mensajes cambiara de tamaño en bucle hasta cerrar la app (#536).
- Se corrigió que los mensajes en cola quedaran ocultos detrás del editor y que desapareciera el conteo de herramientas existentes al llegar nuevas llamadas.
- Se corrigió que los agentes siguieran trabajando, cancelaran preguntas o respondieran dos veces mientras esperaban tu respuesta o aprobación (#535).
- Se corrigió que las respuestas aparecieran como terminadas mientras los agentes en segundo plano seguían en marcha. También se corrigió que los bots rechazaran tus instrucciones directas durante los traspasos (#553).
- Se corrigió que los subagentes enviaran informes duplicados y no recibieran imágenes adjuntas a mensajes enviados durante una respuesta.
- Se corrigió que los reintentos de Claude congelaran a los agentes tras una compactación. También se corrigió que la compactación fallara en lugar de cambiar de modelo cuando el modelo de resumen alcanzaba su cuota (#550).
- Se corrigió la pérdida de límites de contexto personalizados tras cambiar de modelo. También se corrigió que la cuota de un modelo bloqueara otros modelos independientes de la misma cuenta (#562, #548).
- Se corrigió que Antigravity perdiera los niveles de razonamiento guardados, mostrara modelos desactualizados tras cambiar de cuenta y fallara al instalarse en Windows (#566).
- Se corrigió que Antigravity borrara el uso de contexto mostrado durante las llamadas a herramientas y omitiera mensajes recientes al resumir conversaciones largas.
- Se corrigió que `gpt-6.3-astra` no aceptara imágenes con una suscripción de ChatGPT (#559).
- Se corrigió que fallaran los scripts de Windows en rutas con espacios, que la preparación de worktrees no pudiera iniciar `npm` y que las terminales se abrieran con un tamaño incorrecto (#565).
- Se corrigió que los trabajos de Dreamina esperaran indefinidamente detrás de solicitudes anteriores. Tras un reinicio, Mixdog ahora comprueba los resultados de los trabajos que ya estaban pagados.
- Se corrigió que las acciones del navegador fallaran tras cambiar de página o usaran una vista obsoleta de una ventana de Chrome cubierta. También se corrigió que las pestañas de Visualize cambiaran solas o quedaran en blanco tras reconectar (#531, #533, #554).
- Se corrigieron las conexiones lentas en teléfonos y que la vista de pantalla del PC terminara antes de mostrar vídeo. También se corrigieron controles superpuestos, listas de Studio recortadas y miniaturas GIF y WebP faltantes (#557, #556, #552).

## v1.5.5 - 2026-12-09

Esta versión añade la revisión de Goal en el chat, estabiliza el desplazamiento en la transcripción y corrige las tarjetas de preguntas en espera y la eliminación de worktrees compartidos.

### Nuevas funciones

- **Revisión de Goal en el chat** — Se añadió `revise` a la herramienta `goal` para que un agente pueda cambiar el Goal activo cuando se lo pidas (#495, thanks @moooohung).

### Cambios

- Se cambió cómo se muestra la transcripción para que tu posición de lectura se mantenga más estable al desplazarte, cambiar el tamaño de la ventana o desplegar filas de herramientas.
- Se cambiaron los agentes ACP para que sigan respondiendo automáticamente tras alcanzar el límite de salida y vuelvan a intentar una vez ante un rechazo.
- Se cambió la compactación para recortar primero los resultados antiguos de `read` y `grep` solo en conversaciones que no caben en el contexto de ningún modelo.
- Se cambió Configuración › Gestión de modelos para mostrar un estado de carga o de error en lugar de cero mientras se cargan las listas de modelos.
- Se ajustaron la búsqueda, el explorador, el streaming y la supervisión del espacio de trabajo para usar menos CPU y memoria.
- Se cambiaron las pantallas táctiles para mostrar Copiar y Deshacer debajo de tu mensaje como iconos separados en lugar de un menú ⋯.
- Se ajustó el espacio debajo de tu mensaje para que sus iconos de Copiar y Deshacer ya no toquen la respuesta de abajo.
- Se cambió el agente para que responda a un mensaje que envíes en mitad de una tarea antes de volver a esperar trabajo en segundo plano.
- Se cambió la compactación para conservar un índice de los archivos y búsquedas que el agente exploró recientemente, de modo que mantenga su orientación tras compactar.
- Se cambió la compactación automática para detenerse durante el resto del turno con un aviso e indicar al agente que concluya y responda con lo que ya tiene cuando se repite tres veces sin ninguna edición ni respuesta entre medias.
- Se cambiaron las respuestas en idiomas distintos del inglés para conservar los préstamos lingüísticos que sus hablantes usan habitualmente en lugar de sustituirlos por palabras nativas.

### Correcciones de errores

- Se corrigió que una tarjeta de pregunta que seguía esperando respuesta se plegara como cerrada al terminar su turno (#523).
- Se corrigió que un worktree compartido por sesiones en una ejecución anterior no se pudiera eliminar después de que todas las sesiones salieran de él (#526).
- Se corrigió que una sesión ACP se reemplazara por una nueva, resumiendo la conversación, sin ningún aviso (#527).
- Se corrigió que los proveedores que comparten un mismo límite no contaran el uso de forma conjunta y que el límite 7D de Antigravity incluyera los modelos Argon.
- Se corrigió que una sesión de programación con ejecuciones de herramientas plegadas saltara hasta el final al abrirse y que los paneles de subagentes parpadearan antes de estar listos.
- Se corrigió que reintentar una ejecución fallida de tarea programada o webhook la convirtiera en un mensaje escrito normal.
- Se corrigió que los servidores MCP stdio que fallaban al iniciar o se cerraban mostraran solo `transport closed` sin indicar el motivo.
- Se corrigió que los cambios dentro de submódulos de Git y `.git/info/attributes` no llegaran al espacio de trabajo.
- Se corrigió que las sugerencias para el siguiente mensaje ofrecieran formato Markdown o avisos del asistente.
- Se corrigió que el botón de enviar en teléfonos no llegara al extremo derecho del editor de mensajes mientras se ejecuta un turno.
- Se corrigió que la marca de verificación de leído debajo de un mensaje enviado quedara lejos del botón de copiar en teléfonos.
- Se corrigió que el límite de idas y vueltas de un bot con otro agente no volviera a empezar cuando tú mismo le enviabas un mensaje al bot (#529).
- Se corrigió que el desglose del panel de Contexto parpadeara cada vez que se actualizaba la lectura de contexto.
- Se corrigió que el modo de una sola pestaña se quedara en Studio al volver desde el botón Sesiones, y que Atrás omitiera la sesión que acababas de ver.
- Se corrigió que una búsqueda detenida por su límite de tiempo a veces no indicara el archivo en el que se detuvo.
- Se corrigió que al cerrar a veces quedara en ejecución un proceso de comprobación de CLI de agente.
- Se corrigió que las sesiones saltaran o rebotaran al moverse entre categorías en la barra lateral de Sesiones, de modo que las filas ahora se deslizan con suavidad sin desplazar la lista mientras te desplazas.
- Se corrigió que la transcripción saltara o cambiara de diseño mientras terminaba de cargar una sesión.
- Se corrigió que las listas de modelos de Dreamina se quedaran atascadas o borraran los modelos cargados al cargar, y que las comprobaciones de precio en créditos de Studio a veces cargaran indefinidamente en lugar de agotar el tiempo de espera.
- Se corrigió que las sesiones ACP contaran mal el uso de contexto a lo largo de los pasos de herramientas y compactaran antes del límite configurado.
- Se corrigió que al editar y guardar una tarea programada con una expresión cron personalizada se reemplazara por una ejecución diaria a las 09:00 (#530).
- Se corrigió que una sesión ACP se reemplazara y se resumiera su conversación tras un cambio de configuración o de habilidades después de una compactación manual (#527).
- Se corrigió que Reconectar para Dreamina no volviera a iniciar sesión cuando la sesión guardada había caducado.
- Se corrigió que el editor de mensajes, el dock lateral y el panel de sesiones se desplazaran mientras un panel cambiaba a otra sesión.
- Se corrigió que las actualizaciones automáticas del entorno de ejecución de modelos locales se quedaran atascadas en el 99 % en lugar de cambiar al nuevo entorno si terminaban mientras finalizaba una solicitud de modelo local, bloqueando actualizaciones manuales, instalaciones y reversiones.
- Se corrigió que los servidores MCP, las terminales y otros programas en macOS se quedaran colgados a veces al iniciarse cuando varios arrancaban al mismo tiempo.
- Se corrigió que la memoria fallara al iniciarse en Windows cuando el sistema había reservado los puertos que intenta usar primero.

## v1.5.4 - 2026-12-07

Esta versión añade Deshacer para devolver una conversación y los cambios de sus archivos a un mensaje anterior, incorpora el proveedor StepFun y corrige un cierre inesperado del demonio con texto en coreano y los saltos en la transcripción.

### Nuevas funciones

- **Deshacer** — Se añadió Deshacer al menú de los mensajes enviados para devolver la conversación a ese punto y restaurar los archivos modificados después (#485).
- **Restauración forzada de archivos editados manualmente** — Se añadió una opción para restaurar archivos editados manualmente al usar Deshacer, junto con Volver a aplicar para recuperar esos cambios.
- **Proveedor StepFun** — Se añadió StepFun como proveedor con clave API, mostrando el uso de Step Plan tanto para la región global como para China (#497, gracias a @moooohung).

### Cambios

- Se cambió el botón Compactar para que resuma siempre sin importar el tamaño de la conversación, enviando una única solicitud al modelo en cada compactación.
- Se cambiaron los avisos, las notificaciones emergentes y los mensajes de error para que aparezcan en tu idioma en lugar de en inglés sin traducir, dejando disponible el texto original en los detalles.
- Se cambiaron las aprobaciones del navegador para que aparezcan solo cuando un botón confirma un pago o un pedido, aplicando la misma regla en el teléfono y en el PC.
- Se cambiaron las llamadas a herramientas que perdieron su resultado por un fallo inesperado para que aparezcan como Interrumpido en lugar de seguir ejecutándose indefinidamente (#484, gracias a @22nsuk).
- Se cambió el panel de sesiones para que ceda espacio en ventanas estrechas en lugar de cubrir la conversación.
- Se cambiaron los documentos de Office generados a partir de HTML para mantener sus imágenes de vista previa de página fuera de la carpeta del documento (#338).
- Se eliminó el botón de ordenar de la barra de sesiones, ya que ahora la lista se ordena automáticamente.
- Se ajustaron los botones de los mensajes enviados para que queden en una sola línea y se mejoró el tiempo de inicio de la app.

### Correcciones de errores

- Se corrigió que el demonio fallara inesperadamente y perdiera el trabajo de todas las sesiones abiertas cuando el agente Explorar procesaba texto en coreano (#516, #517).
- Se corrigió que la transcripción saltara mientras se generaba una respuesta, al terminar un turno o al desplegar una fila de herramienta al final de la conversación.
- Se corrigió que una carpeta de proyecto permaneciera bloqueada tras archivar sus sesiones y eliminar el proyecto, lo que obligaba a reiniciar para cambiarle el nombre (#518).
- Se corrigió que las paletas `@` y `/` no se abrieran después del primer mensaje de una conversación nueva hasta volver a hacer clic en el editor de mensajes.
- Se corrigió que Copiar respuesta copiara solo el último bloque de una respuesta con varios bloques (#501).
- Se corrigió que algunas conversaciones en salas de bots aparecieran como una pantalla en blanco.
- Se corrigió que las respuestas de los bots de Antigravity aparecieran como mensajes vacíos en las salas grupales (#503).
- Se corrigió que Mixy desapareciera a veces de la barra lateral tras compactar su conversación (#511).
- Se corrigió que los agentes de Antigravity arrancaran lentamente en un disco duro y fallaran con `it did not answer initialize within 60 s` tras una compactación (#500).
- Se corrigió que el proveedor integrado de Gemini limitara los modelos Gemini 4 a un contexto de 256.000 tokens en lugar de la ventana que informa la API (#505).
- Se corrigió que no se pudiera ajustar la altura del panel lateral cuando estaba acoplado en la parte inferior (#514).
- Se corrigió que la lista de agentes mostrara Ultrafast tras seleccionar Fast después de cambiar de cuenta de OpenAI (#515).
- Se corrigió que `setup` devolviera `effortAuto: true` para modelos sin razonamiento Auto, como Grok 4.7 y Gemini 4 Carbon (#504).
- Se corrigió que `setup` fallara al crear, guardar o eliminar un flujo de trabajo con el error `operation id is required` (#520).
- Se corrigió que crear una sesión en modo `worktree` con la herramienta `session` fallara con `InvalidParams` (#509).
- Se corrigió que `visualize open` de un subagente informara de éxito sin que apareciera ninguna pestaña en el panel lateral (#498).
- Se corrigió que la vista previa en Configuración › Pantalla › Editor de mensajes no coincidiera con el diseño actual (#507).
- Se corrigió que guardar un modelo para Explorar mientras estaba desactivado no guardara nada y que una prueba fallida de un proveedor personalizado mostrara el error dos veces.
- Se corrigió que añadir una dirección de conector inaccesible cerrara el cuadro de diálogo sin avisar; ahora se muestra el motivo antes de añadir nada.
- Se corrigió que la lista de dispositivos conectados permaneciera en 0 tras aprobar un dispositivo hasta volver a conectar (#490).
- Se corrigió que las tablas de uso de suscripción se descuadraran o se desplazaran lateralmente en teléfonos y ventanas estrechas (#492).
- Se corrigió que las vistas previas no se pudieran volver a abrir desde una conversación en la app del teléfono, y que los cambios o cierres de pestaña hechos en el teléfono no llegaran al PC.
- Se corrigió que el total de la vista de detalles de Contexto no coincidiera con el uso medido (#488).
- Se corrigió que la cifra de contexto subiera justo después de una compactación aunque la conversación se hubiera acortado.
- Se corrigió que una imagen pegada se registrara con un nombre de archivo distinto al de su leyenda (#487).
- Se corrigió que una clave API o un secreto corto ocultara palabras comunes en los mensajes de error de los proveedores (#479).
- Se corrigió que el ajuste de tokens máximos de salida de un proveedor personalizado no llegara a la solicitud y que los agentes no encontraran un proveedor por el nombre que le diste.
- Se corrigió que la app no pudiera iniciar un núcleo cuando quedaba un registro de ejecución obsoleto (#478).

### Otros

- Se actualizó el runtime incluido de llama.cpp para admitir Qwen4-35B-A3B (#491).
- Se actualizaron las dependencias con avisos de seguridad, incluidas `dompurify`, `ws`, `electron` y `vite` (#470, #471, #472, #473, #474).

## v1.5.3 - 2026-12-03

Esta versión añade el conector de Dreamina, amplía Studio con edición de imágenes y vídeo, incorpora citas de respuestas con chat paralelo y sugerencias para el siguiente mensaje, y renueva la interfaz móvil junto con el aislamiento de Antigravity, la compactación y la fiabilidad multimedia.

### Nuevas funciones

- **Studio y herramienta de medios ampliados** — Se añadieron edición de imágenes y vídeo, vistas divididas de Studio y tableros de galería, progreso en directo tras reinicios y acciones equivalentes en la herramienta `media`.
- **Conector de Dreamina** — Se añadió Dreamina en Extensiones › Conectores para generar y editar imágenes, vídeos y audio en Studio y en la herramienta `media`.
- **Citas y chat paralelo** — Se añadió un menú de selección en las respuestas para citar fragmentos como bloques eliminables o hacer preguntas de seguimiento en un chat paralelo `/btw` (#346).
- **Sugerencias para el siguiente mensaje** — Se añadió una sugerencia opcional en el editor de mensajes tras las respuestas, disponible en Configuración › Pantalla › Conversación, que se acepta con Tab o la flecha derecha (#443).
- **Webhooks de Telegram** — Se añadió un tipo de webhook `telegram` que verifica su propia cabecera `X-Telegram-Bot-Api-Secret-Token` sin exponer el secreto a las ejecuciones (#464).
- **Pegar imágenes desde el portapapeles en Android** — Se añadió la posibilidad de pegar imágenes desde el portapapeles mediante el teclado de Android y el menú de añadir del editor de mensajes.

### Cambios

- Se cambiaron los menús móviles, Configuración, las pantallas de comandos y Studio para usar hojas inferiores, navegación de Configuración en dos niveles, paletas a pantalla completa y diseños con área segura.
- Se cambiaron las conversaciones reanudadas para que inicien su primer turno sin esperar a que se conecten los servidores MCP; las llamadas a servidores en proceso de conexión esperan y se reintentan limpiamente.
- Se cambiaron las sesiones de Antigravity para ejecutarse en procesos de servidor aislados y precalentar un único servidor en espera para nuevas tareas, reduciendo los tiempos de arranque y los procesos residuales.
- Se cambió el dictado por voz para usar la carpeta, los archivos y los términos recientes de la sesión como contexto, al tiempo que filtra el ruido que no es voz y los bucles repetidos.
- Se cambiaron los archivos locales demasiado grandes para que se adjunten por ruta, de modo que la IA pueda leerlos directamente desde el disco en lugar de fallar con un error de tamaño (#463).
- Se cambiaron los recuentos de tokens GPT en la vista Contexto para usar el vocabulario publicado del tokenizador y mostrarse como un único recuento combinado.
- Se añadieron los campos activos `provider` y `model` de la sesión a las cargas útiles del hook `PreToolUse` (#332).
- Se ajustaron los diseños de escritorio, Configuración, los cuadros de diálogo, el editor de rutas, los menús de modelos de Studio y las traducciones a 11 idiomas para ofrecer pantallas estrechas más limpias y avisos más claros.

### Correcciones de errores

- Se corrigió que las importaciones de contraseñas y cookies de Chrome 157+ en Windows fallaran con un único error genérico de elevación, actualizando el helper y separando los mensajes de fallo de elevación (#468).
- Se corrigió que las aprobaciones del navegador también aparecieran como una tarjeta de herramienta duplicada `approval requested by hook`, y que las aprobaciones ACP externas perdieran el nombre de su agente o las reglas de consentimiento solo permanentes.
- Se corrigió que las comprobaciones de cuota de Antigravity lanzaran procesos CLI en segundo plano en estado inactivo; ahora el uso consulta el servidor oficial en ejecución solo mientras hay una sesión activa (#461).
- Se corrigió que la compactación de ACP descartara sesiones o perdiera hallazgos de herramientas al fallar; ahora los resúmenes se guardan de forma atómica y conservan resultados de herramientas más completos.
- Se corrigió que la generación de imágenes de Gemini y las descargas multimedia fallaran con errores HTTP/2 y mensajes poco claros de `fetch failed`.
- Se corrigió que las habilidades sin un disparador `when_to_use` omitieran su descripción y se eliminó el límite de 80 habilidades en la lista (#459).
- Se corrigió que la lista de modelos de ChatGPT se quedara atrás respecto a los modelos recién publicados.
- Se corrigió que la transcripción saltara al arrastrar la barra de desplazamiento o seleccionar texto, y que se dibujara brevemente sobre un hueco vacío al volver a una sesión.
- Se corrigió que desplazar transcripciones con tablas aumentara de forma constante el uso de memoria de la página en el escritorio.
- Se corrigió que las ventanas sin respuesta o los renderizadores finalizados por el sistema permanecieran en blanco, mostrando ahora un aviso para recargar y añadiendo una acción de recarga de la interfaz en la bandeja del sistema.
- Se corrigió que las páginas de visualización permanecieran ocultas mientras esperaban tu entrada y que las imágenes insertadas por scripts no se cargaran en la app del teléfono.
- Se corrigió que Configuración en el teléfono atrapara el foco del teclado en lugar de retroceder limpiamente al pulsar Escape.
- Se corrigió que el arranque de la memoria en Windows se detuviera durante minutos cuando el sistema operativo reserva puertos en el rango de escaneo.
- Se corrigió que las etiquetas `<br>` de una respuesta del modelo acabaran literalmente en los títulos de sesión generados.
- Se corrigió que las sesiones en Requiere tu atención o Trabajando no pudieran arrastrarse a Favoritos ni a carpetas de proyecto en la barra lateral.
- Se corrigió que el selector de modelos se abriera con el modelo seleccionado fuera de la vista y que el clic central desplazara la lista.
- Se corrigió que no se abrieran las vistas previas de archivos editados por agentes fuera de la carpeta del proyecto, y se movieron los avisos de archivo faltante y error de vista previa junto al panel.
- Se corrigió que el indicador de escritura en los chats de bots no siguiera la última respuesta del turno.
- Se corrigió que los agentes al finalizar mostraran brevemente un estado `unknown` antes de estabilizarse.
- Se corrigió que los botones de icono móviles mantuvieran un resaltado al pasar el cursor bloqueado, que el botón `+` del panel lateral se recortara en teléfonos estrechos y que las filas de Configuración no ajustaran el texto en varias líneas.
- Se corrigió que la paleta de comandos se recortara por debajo de ventanas de escritorio estrechas y se eliminó el botón de actualizar duplicado sobre las cuentas ACP de Antigravity conectadas.
- Se corrigió que los excesos del límite de archivos adjuntos recortaran demasiados adjuntos anteriores en lugar de reducirlos limpiamente a referencias.
- Se corrigió que una lista vacía en Mis habilidades repitiera el botón de añadir en lugar de mostrar un mensaje de estado vacío.
- Se corrigió que las preguntas y los traspasos de Antigravity que tardaban mucho parecieran respondidos; ahora la tarjeta permanece abierta hasta que respondas.
- Se corrigió que las sesiones de programación normales pidieran aprobación en cada llamada a herramienta de Antigravity sin clasificar.

## v1.5.2 - 2026-12-01

Esta versión comparte el orden de la barra lateral de Sesiones entre el escritorio y el teléfono, y corrige la vista de pantalla en el teléfono, el inicio de sesión en un conector y una lista de agentes vacía.

### Cambios

- Se cambió el orden de las secciones y las carpetas de proyecto en la barra lateral de Sesiones para que se comparta entre el escritorio y el teléfono, y ahora las secciones pueden moverse por encima o por debajo de los proyectos (#426).

### Correcciones de errores

- Se corrigió que la vista de pantalla de una pestaña del navegador en el teléfono desconectara el escritorio, impidiendo que la vista apareciera (#445).
- Se corrigió que el inicio de sesión en conectores como Capacities fuera rechazado con `invalid_scope` (#444).
- Se corrigió que la lista Agentes en Workflows apareciera vacía cuando las instrucciones de los agentes eran largas (#446).
- Se corrigió que al eliminar un chip de archivo adjunto se contrajeran los espacios repetidos en el mensaje que se estaba escribiendo (#447, gracias a @22nsuk).
- Se corrigió que una respuesta de OpenAI se cortara cuando comenzaba justo antes del límite de 60 minutos de la conexión (#449).
- Se corrigió que `/resume` en la terminal no abriera el chat elegido y que cerrar la terminal tardara más de 2,5 segundos (#452).
- Se corrigió que las opciones de la barra de Uso, como el porcentaje y el número de espacios, volvieran a sus valores predeterminados al reiniciar la app de escritorio (#451).
- Se corrigió que todas las búsquedas web fallaran cuando se enrutaban a Antigravity (#453).
- Se corrigió que Antigravity mostrara «Sin modelos» para una cuenta de Google que solo tiene modelos de Gemini (#454).
- Se corrigió que modelos de la API de OpenAI como GPT-6.2 Sol y GPT-6.2 Astra no aparecieran en la lista de modelos (#457).
- Se corrigió que un mensaje enviado desde el teléfono no se entregara hasta volver a la app si se salía justo después de enviarlo (#427).
- Se corrigió que la rama mostrada para un proyecto en un Mac se quedara en la anterior tras cambiar de rama dos veces en rápida sucesión.
- Se corrigió que el botón del micrófono desapareciera del editor de mensajes, en el escritorio y en el teléfono, tras una actualización para quienes habían instalado antes la transcripción de voz.
- Se corrigió que los cambios de un turno mostraran un error en lugar del diff para un archivo editado fuera de la carpeta del proyecto.
- Se corrigió que un Mac se congelara durante decenas de segundos al convertir o previsualizar varios documentos de Office a la vez.
- Se corrigió que el estado de la herramienta en ejecución perdiera lo que una herramienta había informado al iniciarse la siguiente llamada a una herramienta.
- Se corrigió que la app de iOS no se actualizara con 1.5.1; la compilación de TestFlight ahora coincide con la app de Android.

## v1.5.1 - 2026-11-30

### Cambios

- Los errores ahora muestran un titular breve y el siguiente paso, con el texto original en «Mostrar detalles»; los estados transitorios ya no se muestran como errores.
- Se mejoraron la eficiencia y la tasa de errores de las herramientas integradas en general.
- Búsqueda de archivos y consultas de estructura de código más rápidas en carpetas grandes.
- Se añadió la opción «Mostrar porcentaje en la barra» al menú Uso; al activarla, el porcentaje de uso del periodo más largo se muestra como número debajo de cada barra de proveedor (#441).
- Se ajustaron los encabezados de las respuestas para que sean más pequeños y ligeros, de modo que los títulos de sección ya no destaquen por encima del texto que los rodea.

### Correcciones de errores

- Se corrigió que los resúmenes de conversación y la limpieza de memoria fallaran cuando los proveedores están conectados solo mediante inicio de sesión; las sesiones de Antigravity se detenían en el primer resumen (#429, #431).
- Se corrigió que Shift+Enter durante la escritura en coreano moviera el último carácter a la línea siguiente y añadiera una línea vacía adicional (#425).
- Se corrigió que los comandos de shell retuvieran una sesión durante decenas de minutos en Windows cuando PowerShell no se iniciaba; ahora el límite de tiempo de la llamada cubre también el inicio y se prefiere un PowerShell 7 instalado frente a la versión de la Store (#428).
- Se corrigió que el interruptor de Git y GitHub indicara que faltaba Git en Windows aunque el panel de Git lo hubiera encontrado; el interruptor, la lista de herramientas y el panel ahora buscan Git de la misma manera (#424).
- Se corrigió que las instrucciones de seguimiento a un agente que había visto imágenes se rechazaran con «0 of N images in this conversation are checked»; las imágenes ya comprobadas no se vuelven a contar y la instrucción de un agente espera a que termine la comprobación (#432, #434).
- Se corrigió que la lista de modelos del perfil del bot no mostrara los modelos de Antigravity después de conectar Antigravity; la lista ahora sigue al agente cuando queda listo o se desconecta (#433).
- Se corrigió que el motor no se iniciara tras la actualización cuando la carpeta de datos contiene un punto de unión (junction) o un enlace simbólico; ahora los elementos enlazados se dejan intactos (#416).
- Se corrigió que los mensajes enviados mientras se ejecuta una tarea aparecieran fuera de lugar o no aparecieran en absoluto (#417).
- Se corrigió que las solicitudes de configuración desde una conversación no llegaran a la app de escritorio o esperaran mucho tiempo sin respuesta (#418).
- Se corrigió que los agentes ACP se instalaran y actualizaran al inicio mientras la función estaba desactivada (#419).
- Se corrigió que Antigravity apareciera como conectado antes de que terminara el inicio de sesión en Gemini; ahora un paso fallido muestra el motivo y una opción para reintentar (#423).
- Se corrigió que Linux abriera una nueva conexión con el llavero en cada lectura de clave, lo que provocaba solicitudes repetidas de desbloqueo (#412; gracias a @115dkk por #421).
- Se corrigió que algunos programas de shell no lograran iniciarse en Windows (#415).
- Se corrigió que los embeddings de memoria no se ejecutaran en Linux (#414).
- Se corrigió que la lista de modelos de Vertex AI fallara siempre al cargarse y que los modelos de Gemini rechazaran el nivel de esfuerzo `xhigh` (#413; gracias a @moooohung por #422).
- Se corrigió que las sesiones de bot recibieran instrucciones de progreso destinadas a sesiones de programación (#410).
- Se corrigió que las tablas anchas, los encabezados largos y los enlaces de archivos largos se cortaran en el borde de la conversación; ahora las tablas anchas se desplazan horizontalmente.
- Se corrigió que la app del teléfono devolviera un mensaje enviado como agotado tras volver del segundo plano.
- Se corrigió que las sesiones archivadas cuyo período de retención había vencido no se eliminaran mientras se ejecutaba una tarea de shell.
- Se corrigió que los servidores MCP dejaran sus procesos en ejecución al detenerse.
- Se corrigió que `mixdog exec` terminara con un código de salida y un registro distintos a los de 1.4.5 al interrumpirse.
- Se corrigió que la app de iOS no se actualizara con 1.5.0; la compilación de TestFlight ahora coincide con la app de Android.
- Se corrigió que la lista de modelos de OpenCode Go apareciera vacía sin motivo; ahora se muestran los modelos habilitados en la consola de OpenCode y, cuando no hay ninguno disponible, la app indica qué hacer (#436).
- Se corrigió que la memoria no se iniciara en cuentas de Windows cuyo nombre de usuario contiene caracteres no ingleses (#437).
- Se corrigió que los demás agentes del mismo servidor se desconectaran con «The agent's session was closed.» cuando un agente tardaba en abrirse.
- Se corrigió que los agentes de Antigravity consumieran cada vez más memoria durante una sesión larga.
- Se corrigió que los agentes de Antigravity compactaran la conversación una y otra vez en tareas largas sin llegar a terminar.
- Se corrigió que los agentes aparecieran como finalizados mientras su trabajo seguía en ejecución; ahora el informe indica qué sigue en curso.
- Se corrigió que se ocultaran números y palabras cortos en las conversaciones después de introducir un código de inicio de sesión de dispositivo.
- Se corrigió que la herramienta de memoria pudiera eliminar todos los recuerdos guardados ante una solicitud mal formada.
- Se corrigió que el uso de memoria de la app creciera bruscamente a medida que el historial en pantalla se hacía largo.
- Se corrigió que un agente detenido con «Compact failed.» volviera a fallar cada vez que se iniciaba con la misma etiqueta; ahora se inicia en una sesión nueva y el fallo indica su causa (#435).
- Se corrigió que las programaciones no se ejecutaran a la hora prevista y se omitieran en silencio después de que el reloj del PC se ajustara automáticamente; ahora las ejecuciones omitidas quedan registradas.
- Se corrigió que un ligero toque en la rueda del ratón o en el trackpad hiciera que la conversación dejara de seguir una respuesta en curso; ahora solo deja de seguirla al desplazarse hacia arriba.
- Se corrigió que se abriera sola una página de inicio de sesión de Google en el navegador durante las actualizaciones de uso de Antigravity, por ejemplo después de que el PC saliera de la suspensión (#442).
- Se corrigió que el inicio de sesión de Antigravity se quedara en «Esperando…» sin enlace ni página del navegador en algunos PC con Windows; ahora muestra el paso actual y el motivo del fallo (#440).
- Se corrigió que Computer Use hiciera clic en el lugar equivocado con modelos de Gemini.
- Se corrigió que las sesiones de Antigravity volvieran a resumir la conversación en el siguiente turno justo después de compactarla, y que la velocidad de tokens mostrara cifras imposibles.
- Se corrigió que las filas de la conversación parpadearan o se desplazaran mientras trabaja un agente: tarjetas de herramientas que destellaban, tarjetas de preguntas que saltaban al responderlas (incluso desde otro dispositivo) y líneas de espera duplicadas.
- Se corrigió que un turno que esperaba un comando de shell o una tarea no detectara que otro agente había terminado; ahora la espera termina cuando llega el resultado, como en 1.4.5.


## v1.5.0 - 2026-11-28

Hola a todos los que quieren a Mixdog. Soy Plankton, el mantenedor de Mixdog.

Primero, lamento muchísimo que esta actualización haya llegado mucho más tarde de lo planeado. Muchas gracias de corazón por haber esperado tanto tiempo.

En Mixdog 1.5.0, reconstruí el motor en Rust. Fue una gran transición pensada con el futuro a largo plazo de Mixdog en mente. Como resultado, el motor usa mucha menos memoria, maneja mejor múltiples sesiones y agentes a la vez y funciona de forma más rápida y estable.

Ante el aumento reciente de suspensiones de cuentas de Antigravity, incorporé Antigravity ACP, que se conecta al servidor ACP oficial de Google. Este método pasa por el servidor oficial y se sabe que conlleva un riesgo de suspensión menor que el anterior. De ahora en adelante, por favor usa Antigravity instalando y conectando Antigravity ACP en Configuración › Proveedores › Antigravity ACP.

Es posible que aún queden algunos errores justo después de la transición, pero a partir de ahora volveré a responder y corregirlos de inmediato, como antes. Me esforzaré por mostrarte cómo Mixdog mejora rápidamente.

En el primer inicio después de actualizar, tus datos existentes se convertirán al nuevo formato y se mostrará el progreso. Si tienes muchos datos, esto puede tardar un poco, así que por favor no cierres la aplicación hasta que termine.

Si encuentras algún problema, por favor avísame en [GitHub Issues](https://github.com/tribgames/mixdog/issues) o en la aplicación desde Configuración › Acerca de › Enviar comentarios. Ten en cuenta que, una vez que 1.5.0 se haya ejecutado en una carpeta de datos, 1.4.5 no podrá abrirla. Si cabe la posibilidad de que vuelvas a 1.4.5, copia tu carpeta de datos (`~/.mixdog/data`, o `C:\Users\<username>\.mixdog\data` en Windows) antes de actualizar. Para volver, reinstala 1.4.5 y reemplaza la carpeta de datos por esa copia.

Una vez más, mi más sincero agradecimiento a todos los que le tienen cariño a Mixdog y lo han esperado.

### Nuevas funciones

- **Antigravity ACP** — Se añadió una tarjeta de Antigravity ACP en Configuración › Proveedores para instalar, iniciar y cerrar sesión, con sus modelos y niveles de esfuerzo en el selector de modelos.
- **Panel de sesión** — Se añadieron secciones para objetivo, lista de tareas, agentes, contexto, cambios y salidas, con una tarjeta Agentes que agrupa los agentes por rol y modelo y los filtra por estado.
- **Pestañas de archivos en el panel lateral** — Se añadieron pestañas de archivos al panel lateral que conservan los cambios sin guardar al cambiar entre pestañas.
- **Proxy de red** — Se añadieron los modos de proxy del sistema, personalizado `http`/`https`/`socks5` y desactivado con una prueba de conexión en Configuración › Sistema › Proxy de red (#317).
- **Nuevas sesiones desde cualquier sesión** — Se añadió la posibilidad de iniciar una nueva sesión independiente desde cualquier sesión, no solo desde un chat de bot (#336).
- **Lista de modelos de Vertex AI** — Se añadieron a la lista los modelos ofrecidos por los editores de Vertex AI para que los nuevos modelos de Gemini y Claude aparezcan sin actualizar la app (#363).

### Cambios

- Se cambió el cambio de sesiones para mostrar la conversación al instante y para que las conversaciones largas carguen solo la parte visible.
- Se cambió la conexión remota del teléfono para empezar a conectarse directamente al PC en cuanto se abre, y se añadieron rutas de retransmisión TCP y TLS para redes que bloquean UDP.
- Se cambiaron las cadenas de respaldo para aceptar dos modelos del mismo proveedor y para que cada fila muestre cómo inicia sesión su ruta (#367, #340).
- Se cambió Recientes en la barra lateral para aceptar elementos soltados: un favorito soltado allí deja de ser favorito y una sesión de proyecto sale de su proyecto (#395).
- Se cambiaron las acciones del navegador para probar primero sesiones existentes e inicios de sesión guardados, delegando solo contraseñas, tarjetas, códigos o verificaciones de identidad.
- Se cambió la app de Android para mostrar una pantalla de reconexión, reconectarse automáticamente al volver la red o reabrir la app y ofrecer "Elegir otro PC".
- Se cambió la eliminación de worktrees para borrar una rama solo cuando la creó Mixdog y git la considera fusionada.

### Correcciones de errores

- Se corrigió que la app se ralentizara o bloqueara con muchas sesiones abiertas (#316).
- Se corrigió que el teléfono no lograra conectarse directamente al PC desde redes externas y pasara siempre por el servidor de retransmisión.
- Se corrigió que los clics de Computer Use fallaran el objetivo en pantallas HiDPI y que tu propia entrada pausara a todos los agentes en lugar de solo al interrumpido (#323).
- Se corrigió que los workers y subagentes activos aparecieran como bloqueados (#319).
- Se corrigió que las fechas de vencimiento de los tickets de reinicio aparecieran cortadas en la ventana emergente de uso (#324).
- Se corrigió que la línea de estado en vivo superpusiera su texto en ventanas estrechas (#326).
- Se corrigió que el marco de la ventana parpadeara al cambiar el foco en Windows.
- Se corrigió que un disco lleno cerrara el servicio en segundo plano.
- Se corrigió que `/stop` informara como "No se pudo detener" las tareas de shell que ya habían terminado.
- Se corrigió que la app del teléfono abriera tarde los paneles laterales, se desconectara tras una sola confirmación perdida y se quedara atascada al iniciar la entrada de voz.
- Se corrigió que la pestaña de una sesión archivada no se cerrara (#352).
- Se corrigió que los botones del cuadro de diálogo de skins quedaran desplazados fuera de la vista (#384).
- Se corrigió que el botón de archivar apareciera en una posición distinta en cada fila de sesión (#357).
- Se corrigió que los dispositivos HID elegidos en el navegador integrado no lograran conectarse y no mostraran los nombres de los dispositivos (#313, #314).
- Se corrigió que la lista Sesiones mostrara filas en blanco o saltara al principio al volver de otro menú (#315).
- Se corrigió que las fórmulas matemáticas mostraran un error por un momento mientras se transmitían.
- Se corrigió que la app quedara en blanco cuando el motor no podía iniciarse; ahora aparece una tarjeta de fallo de inicio.

## v1.4.5 - 2026-11-03

Esta versión acelera las conversaciones en curso con Claude, organiza el panel Sesiones por proyecto y rama, e introduce tableros de Studio, junto con mejoras de estabilidad para el trabajo en paralelo.

### Nuevas funciones

- **Tableros de Studio** — Agrupa creaciones de Studio en tableros desde el menú del editor de mensajes y explora trabajos anteriores con búsqueda desde la barra izquierda.
- **Proyectos en Sesiones** — Agrupa sesiones por proyecto en el panel Sesiones, con subcategorías para cada rama cuando un proyecto tiene varias ramas.
- **Ajuste de pantalla de inicio** — Elige con qué se abre una nueva ventana de escritorio en la configuración, iniciando por defecto una sesión sin proyecto sin acumular pestañas en blanco (#312).
- **Respuestas de Claude más rápidas** — Las conversaciones en curso con Claude ahora envían solo los mensajes nuevos tras el turno inicial, acelerando las respuestas y recurriendo al envío completo si es necesario.
- **Dispositivos HID en el navegador integrado** — Los sitios web en el navegador integrado ahora pueden conectarse al hardware HID seleccionado (#250).
- **Acciones de página en Visualize** — Los agentes ahora pueden hacer clic, escribir y desplazarse dentro de páginas HTML abiertas en Visualize para inspeccionar interfaces directamente.

### Cambios

- Se cambió el panel Sesiones para iniciar tareas con un botón + en el encabezado y mostrar los bots como filas con su estado.
- Se cambió el Registro de solicitudes para mostrar duraciones en segundos, los modelos solicitados y de respuesta en solicitudes sustituidas (#306) y los precios de lista de la API de suscripción.
- Se cambiaron las notificaciones de la esquina superior derecha para avisar sobre instalaciones, actualizaciones de la app, pausas por límite de uso, inicios de sesión caducados y conversaciones no guardadas.
- Se cambiaron las listas de tareas para registrar elementos pendientes, en curso, completados y descartados, evitando que un paso bloqueado ponga en rojo el anillo de progreso.
- Se ajustaron los paneles laterales y la galería de Studio para compartir espaciado coherente, estilos de estado vacío y degradados superior e inferior.

### Correcciones de errores

- Se corrigieron congelamientos, tirones o cierres inesperados de la app por picos de memoria durante operaciones intensivas como la búsqueda de código (#308).
- Se corrigió que la instalación de una actualización de la app detuviera tareas que aún estaban en ejecución (#308).
- Se corrigió que Claude ignorara un mensaje enviado tras un turno que finalizó sin respuesta, confundiéndolo con la salida de una herramienta.
- Se corrigió que las comprobaciones de worktree en segundo plano tardaran dos minutos en Windows tras cada inicio de la app.
- Se corrigió que las actualizaciones de plugins finalizaran de forma silenciosa sin mostrar ningún aviso (#307).
- Se corrigió que los menús emergentes de contexto quedaran cubiertos en pantallas móviles (#309) y que las marcas de tiempo largas se desbordaran de su columna en el Registro de solicitudes (#310).
- Se corrigió que presionar `F2` en el editor de mensajes no renombrara la sesión activa.
- Se corrigió que el recuento de búsquedas mostrara rutas absolutas en lugar de relativas en carpetas cuyos nombres contienen números y guiones (#304).

## v1.4.4 - 2026-11-02

Se añadió la pestaña Registro de solicitudes en Uso, paneles laterales en vivo para subagentes, historial de navegación entre sesiones y opciones avanzadas para proveedores personalizados.

### Nuevas funciones

- **Registro de solicitudes** — Se añadió una pestaña Registro de solicitudes en Uso que filtra por período, estado y modelo, mostrando tokens, costo, duración y estado (#300).
- **Panel lateral de subagentes** — Se añadió la apertura de subagentes desde la ventana Agentes o el editor de mensajes; se pliega con `Ctrl+B` y mantiene legibles sesiones finalizadas.
- **Navegación de sesiones** — Se añadió navegación adelante y atrás por sesiones y ubicaciones del editor con `Ctrl/Cmd+[` / `]`, `Alt+Left`/`Right` y botones laterales del ratón (#289).
- **Opciones de proveedores personalizados** — Se añadieron parámetros JSON avanzados, encabezados HTTP personalizados y estrategias de enrutamiento en OpenRouter (Auto, Price, Speed, Latency) en Configuración → Modelos (#231).
- **Atajos de zoom de interfaz** — Se añadió el ajuste de escala de la interfaz del 85% al 150% en pasos del 5% usando `Ctrl/Cmd+=`, `Ctrl/Cmd+-` y `Ctrl/Cmd+0` (#286).

### Cambios

- Se ajustó Computer Use para transmitir deltas de elementos, reutilizar OCR y enviar desplazamiento y combinaciones de teclas en segundo plano a ventanas de Mixdog sin tomar el foco.
- Se cambió Mixy para responder directamente lo que pueda resolver sola, pasar tareas a otro bot solo si se le nombra o continúa su labor, y usar subagentes en los demás casos.
- Se sincronizaron las preguntas de sesiones derivadas entre chats, resolviendo ambas tarjetas a la vez al responder, cerrar o agotarse el tiempo.
- Se cambió la gestión de memoria para guardar preferencias explícitas automáticamente y solicitar confirmación ante propuestas del agente o alcances ambiguos.
- Se cambió la mascota del bot de escritorio para que solo aparezca cuando se activa explícitamente en la configuración.
- Se cambió la página Bots para ocultar el grupo Agentes por defecto; se activa desde el menú ⋯ de la página y se conservan las elecciones previas.
- Se ajustó la lista de tareas sobre el editor de mensajes para facilitar su lectura: la nota de cada elemento ahora aparece en su propia línea debajo.

### Correcciones de errores

- Se corrigieron las tarjetas de finalización y filas de progreso duplicadas en cadenas de transferencia, mostrando una sola tarjeta y fila de progreso por respuesta.
- Se corrigió que las tareas en segundo plano (ciclo de memoria, búsqueda web) mostraran su prompt como nombre de sesión en el Registro de solicitudes; ahora muestran su acción con la etiqueta Interno.
- Se corrigió un error por el cual Explore no se ejecutaba cuando estaba configurado únicamente con un proveedor de modelos OAuth (#301).
- Se corrigió el fallo de tareas iniciadas fuera de repositorios Git cuando la opción de worktree predeterminada estaba activa (#297).
- Se corrigió que al eliminar un plugin se pudieran borrar archivos externos mediante enlaces dentro de su carpeta, y los bloqueos `EPERM` en Windows al actualizar (#296).
- Se corrigió que las programaciones y webhooks de bots archivados se activaran estando deshabilitados o no se rearmaran al restaurar el bot.
- Se corrigió que los comandos silenciosos de terminal en segundo plano aparecieran como correctos a pesar de estar bloqueados más allá del límite de progreso.
- Se corrigió el bloqueo del navegador integrado al eliminarse un iframe durante la ejecución de un comando activo.
- Se corrigió que Computer Use rechazara acciones posteriores tras escribir en campos de texto o no liberara los botones del ratón durante detenciones de emergencia.
- Se corrigió que una sesión eliminada definitivamente volviera a aparecer si la aplicación se cerraba justo después.

## v1.4.3 - 2026-10-31

Se añadieron los ajustes de Worktrees y la limpieza de ramas, se reemplazaron las tareas de Goal por listas de tareas de sesión y se introdujeron estilos del editor de mensajes personalizables.

### Nuevas funciones

- **Ajustes de Worktrees** — Se añadió Configuración → Worktrees con uso de disco, acciones para abrir y eliminar, y limpieza automática tras 15 worktrees o 30 días sin uso.
- **Acciones de ramas para worktrees** — Se añadieron las acciones Nueva rama, Nuevo worktree y Limpiar al pie del menú de ramas, con resaltado de búsqueda; Limpiar permanece deshabilitado si no hay nada seguro que eliminar.
- **Lista de tareas de sesión** — Se añadió una lista de tareas de sesión que reemplaza las tareas de Goal, mostrando el progreso del agente en vivo y conservando tareas y objetivos al cerrar.
- **Estilos del editor de mensajes** — Se añadieron los estilos Simple, Estándar y Detallado en Configuración con vista previa, barra responsiva y confirmación opcional de respuestas (#270, #276).
- **Ajustes de delegación** — Se añadió una página dedicada en Configuración → Delegación para instrucciones de orquestación, y edición directa en Estilo de salida con restablecimiento (#291).
- **Subagentes ejecutores de rutinas** — Se añadió la selección de un subagente ejecutor con su propio modelo para tareas programadas y webhooks.
- **Importación de Claude Desktop Cowork** — Se añadió la importación de conversaciones de Claude Desktop Cowork, listando primero las conversaciones destacadas (#283).
- **Enlaces de rutas en el chat** — Se añadió la apertura de enlaces de rutas del PC desde el chat: carpetas como raíz en el panel de archivos y archivos previsualizables en Visualize (#277).
- **Gestos para imágenes en móviles** — Se añadieron gestos de pellizcar, desplazar y doble toque para ampliar imágenes en el chat y Visualize en teléfonos (#275).
- **Uso de llamadas Fast** — Se añadió una fila de desglose de uso para llamadas Fast de un modelo, con tablas responsivas adaptadas a pantallas de teléfonos (#288).
- **Automatización del ciclo de sesiones** — Se añadió el archivado automático de sesiones inactivas tras 7 días y su eliminación tras 90 días durante periodos de inactividad.
- **Pausa de notificaciones con PC en uso** — Se añadió la pausa de notificaciones push en el teléfono mientras se está utilizando activamente este PC.

### Cambios

- Las filas de actividad de herramientas ahora agrupan operaciones repetitivas en etiquetas con recuento y nombre de tarea, como «Gestión de worktrees ×4».
- Los ajustes e instrucciones cambiados en cualquier lugar ahora se aplican en el siguiente turno sin reiniciar sesiones ni invalidar la caché de prompts.
- La búsqueda web ahora se carga de inmediato sin una llamada diferida de herramienta, acelerando las consultas.
- El gesto de deslizar para cerrar el navegador remoto en teléfonos ahora solo funciona desde el borde izquierdo para evitar cierres accidentales al interactuar.
- La lectura de uso de tokens del agente en el editor de mensajes ahora se actualiza en aproximadamente un segundo tras cada llamada al modelo.
- La recolección de basura en reposo ahora también limpia la memoria de búfer externo, reduciendo el consumo de memoria del demonio.
- Se cambió el límite de tiempo de un Goal para que sea solo un tope máximo; los agentes terminan cuando el trabajo se verifica en vez de agotar todo el período, eliminando `--time-mode`.

### Correcciones de errores

- Se corrigió la pérdida de turnos no guardados tras bloqueos o reinicios añadiendo transferencia duradera de turnos y recuperación de puntos de control.
- Se corrigió el bloqueo del renderizador de escritorio al soltar el ratón tras seleccionar texto arrastrando.
- Se corrigió que el cambio de sesión reconstruyera transcripciones o repitiera animaciones manteniendo montadas las conversaciones recientes.
- Se corrigió que los Goals atascados contaran tiempo de inactividad en el presupuesto, repitieran avisos o reemplazaran un Goal existente sin confirmación.
- Se corrigió la caducidad del inicio de sesión en conectores tras una hora solicitando tokens de actualización y se evitó el cambio de cuenta por nombres reutilizados (#285).
- Se corrigió que las actualizaciones de plugins en Windows fallaran con errores de bloqueo de archivos `EPERM` al renombrar carpetas (#284).
- Se corrigieron los fallos de instalación causados por la eliminación de scripts de onnxruntime-node durante la limpieza de embeddings (#282).
- Se corrigió el bloqueo al iniciar el servicio de memoria por bloqueos huérfanos de PostgreSQL tras salidas inesperadas de procesos (#278).
- Se corrigió el fallo de reCAPTCHA y widgets de autenticación en el navegador integrado concediendo acceso al almacenamiento compatible con Chrome.
- Se corrigió que los informes de subagentes no llegaran al agente Lead al ser interrumpidos por recordatorios, entradas en cola o fallos posteriores.
- Se corrigió que Computer Use reiniciara el host de entrada en lecturas lentas de pantalla y reportara observadores rotos en breves pausas de entrada.
- Se corrigió que las búsquedas de recuerdos perdieran palabras con contenido en coreano en consultas mixtas y se optimizó el escaneo de términos exactos.
- Se corrigió que los enlaces web y pestañas del navegador en teléfonos vinculados no se adaptaran a pantallas móviles ni abrieran en Visualize.
- Se corrigió la superposición de filas de color con descripciones en ventanas estrechas de Configuración y se evitó sobrescribir cambios simultáneos de instrucciones (#287).
- Se corrigió que ejecutar `npm ci` dentro de un worktree vaciara el `node_modules` del checkout principal; ahora cada worktree instala sus propias dependencias.
- Se corrigió que reenviar una tarea que falló al iniciar (como en carpetas sin soporte para worktrees) repitiera «could not be resumed» hasta reiniciar (#279).
- Se corrigió que las herramientas de Git y documentos de Office fallaran en Windows cuando la ruta de la carpeta temporal de la sesión era demasiado larga.
- Se corrigió la falta del control de esfuerzo de razonamiento en los modelos Gemini 4 Argon y Gemini 3.8 Flash de Vertex AI; ahora se muestra la opción (Low, Medium, High) y se envía con la solicitud (#292).

## v1.4.2 - 2026-10-29

Se mejoró el arnés de agentes con Explore, un agente dedicado a la exploración, y una verificación más sólida con la habilidad Test Suite, además de añadir Vertex AI y varias cuentas por conector.

### Nuevas funciones

- **Explore** — Se añadió un agente de exploración opcional de solo lectura al que Lead puede encargar varias preguntas de código a la vez; elige su modelo en Workflows → Agentes integrados.
- **Habilidad Test Suite** — Se añadió una habilidad integrada para escribir, ejecutar, diagnosticar y depurar las pruebas de un proyecto.
- **Vertex AI** — Se añadió Vertex AI con modelos Gemini, Claude y abiertos, iniciando sesión con una clave de cuenta de servicio, tu sesión de gcloud o una clave API en modo exprés (#249).
- **Varias cuentas en un conector** — Ahora puedes vincular varias cuentas a un mismo conector; los agentes usan la última cuenta utilizada a menos que indiques otra.
- **Claves y cabeceras de proveedores personalizados** — Se añadieron claves API adicionales que toman el relevo cuando una agota su cuota, así como cabeceras HTTP propias en cada solicitud (#233, #239).
- **Permisos de herramientas de conectores para bots** — Se añadieron las opciones Auto, Requiere aprobación y Desactivado por herramienta para cada conector en el perfil de un bot (#264).
- **Aprobar desde el bot en pantalla** — Se añadieron la solicitud y los botones Permitir y Denegar al bocadillo del bot en pantalla.
- **Detener todos los comandos en segundo plano** — Se añadió `/stop` para detener todos los comandos en segundo plano de una sesión, además de `/shells` y `/mcp login` en la aplicación de escritorio.

### Cambios

- Los agentes ahora corrigen la causa de una comprobación fallida en lugar de volver a ejecutarla, ampliar su tiempo de espera o saltársela.
- Las revisiones periódicas de los bots y el precalentamiento de la caché de prompts ahora vienen desactivados de forma predeterminada.
- La aplicación de escritorio y la CLI ahora siguen el proxy del sistema, aplicando scripts PAC y excepciones por dirección en el escritorio y manteniendo la conexión directa para direcciones locales y de red local (LAN).
- Las filas de actividad de herramientas ahora muestran el tiempo transcurrido solo mientras el comando sigue en ejecución.
- Cuando se detiene un agente por considerarse que se ha quedado sin avanzar, ahora deja una fila `stall_abort` en `history/tool-failures.jsonl` para poder informar si se detuvo por error.
- Git en Windows ahora inicia `git.exe` directamente y registra los cambios de cada turno con menos procesos, agilizando los turnos, Deshacer/Reaplicar y las llamadas a la herramienta git.

### Correcciones de errores

- Se corrigió la detención de comandos en Windows: los procesos secundarios seguían ejecutándose tras Detener, Liberar de todos modos, un tiempo de espera agotado o el cierre de una sesión, un comando en segundo plano podía bloquearse al detenerse y un proceso antiguo no relacionado podía confundirse con un proceso residual (#259). Ahora cada comando se ejecuta en su propio trabajo de Windows; `MIXDOG_SHELL_ALLOW_BREAKAWAY=1` permite que un comando inicie procesos fuera de él.
- Se corrigió que en una sala grupal cada bot repitiera «no pudo responder» al agotarse el límite de uso; ahora se detiene una sola vez e indica el motivo.
- Se corrigieron las vistas de sesión: las sesiones largas o compactadas no permitían desplazarse hasta el primer mensaje, aparecía «Sesión no disponible» mientras otras sesiones enviaban actualizaciones grandes y el cajón de Sesiones del teléfono abría la página de Bots en lugar del chat.
- Se corrigió que las conversaciones de Codex guardadas únicamente como archivos comprimidos fallaran al importarse (#262).
- Se corrigió que el inicio de sesión de un conector repitiera el error "Unrecognized client_id" cuando el servicio olvidaba el registro de Mixdog (#269).
- Se corrigió que la TUI cortara las URL largas de inicio de sesión, y se añadió `Ctrl+Y` para copiarlas (#261).
- Se corrigió que la entrada de voz no se iniciara y que fallara el guardado de la configuración o de las sesiones en PCs con Windows con mucha carga.
- Se corrigió que las celdas de tabla con texto en chino o japonés desbordaran el marco de la tabla.
- Se corrigió que a los modelos de Vertex AI les faltara la opción de nivel de servicio (Standard, Flex, Priority) y que las solicitudes Flex en cola se cortaran al cabo de un minuto (#271).
- Se corrigió que un único fallo al leer el progreso detuviera el temporizador de actividad y provocara que el agente se detuviera por error al parecer que no avanzaba.
- Se corrigió que `verify` de Computer Use desistiera a los 2 segundos sin importar `timeout_ms` y esperara innecesariamente cuando no se podía leer el texto de una ventana con permisos elevados (#274).

## v1.4.1 - 2026-10-27

Se corrigieron el inicio de sesión a través de SSH, los fallos de configuración de acceso al PC y la detención de agentes en modelos de Anthropic, y se añadió un selector de vista para las pestañas de Visualize en paralelo.

### Nuevas funciones

- **Inicio de sesión sin navegador** — Se añadió el inicio de sesión mediante código de dispositivo para ChatGPT y Grok, mostrándose la URL o el código de inicio de sesión en el panel TUI a través de SSH o sin pantalla (#242).
- **Selector de vista de Visualize** — Se añadió un selector de vista a la píldora de zoom de una pestaña de Visualize en paralelo, para mostrar ambos paneles o uno a la vez.`
- **Instalación de APK desde el chat** — Se añadió la apertura de un APK descargado en el instalador de paquetes de Android en lugar del menú de compartir (#241).

### Cambios

- Se modificaron los bots para comunicarse con otro bot mediante su bot id al enviar mensajes, leerlo o consultarlo.
- Se modificaron la barra lateral, los puntos de no leído y el inicio de agentes para responder más rápido con listas largas de sesiones.

### Correcciones de errores

- Se corrigió el fallo de configuración del acceso al PC en equipos cuya raíz de unidad tiene un permiso de solo herencia, y se muestra por qué no finalizó una aprobación (#251).
- Se corrigió que los agentes en modelos de Anthropic se detuvieran por inactividad mientras pensaban o escribían un archivo grande (#248).
- Se corrigió que los agentes en rutas personalizadas de Responses se consideraran inactivos antes de su primera salida (#244).
- Se corrigió que Computer Use, Browser Use y las devoluciones de llamada de inicio de sesión fallaran con un error "bad port" en algunos PC.
- Se corrigió que la selección de un modelo principal en el proveedor de un modelo de respaldo fallara con "duplicate route provider".
- Se corrigió que el cambio automático a un modelo de respaldo enviara todas las herramientas MCP a la vez.
- Se corrigió la pérdida del historial inicial, títulos o páginas en conversaciones importadas de Claude y Codex, y se mostró el uso de herramientas como filas de actividad contraídas (#245).
- Se corrigió que quedaran worktrees huérfanos y que la rama predeterminada se incorporara a un worktree administrado (#247).
- Se corrigió que un bot siguiera mostrándose como trabajando tras finalizar su tarea delegada y que una sesión compactada no mostrara su punto de completado.
- Se corrigió que la caché de prompts se reconstruyera tras una solicitud interrumpida o un reinicio.
- Se corrigió la pérdida del borde inferior en tablas o bloques de código al final de una respuesta, y la pérdida del espacio entre celdas en tablas estrechas de teléfonos.

## v1.4.0 - 2026-10-27

Se mejoró el trabajo remoto desde el teléfono junto con Browser Use y Computer Use, y se optimizó el entorno de agentes para omitir comprobaciones redundantes y completar el trabajo más rápido.

### Nuevas funciones

- **Pantalla remota del PC** — Se añadió la visualización y el control de la pantalla de tu PC desde el teléfono mediante una conexión WebRTC directa con teclas especiales y una píldora de estado en el PC.
- **Acceso al PC** — Se añadió el acceso opcional a avisos de administrador, la pantalla de bloqueo y `Ctrl`+`Alt`+`Del` desde tu teléfono, aprobado una vez en la configuración de Computer Use o con tu contraseña de Windows.
- **Vista en vivo del navegador** — Se añadió la transmisión del navegador integrado a tu teléfono a través de WebRTC, adaptando las páginas asumidas a tu pantalla y permitiendo escribir directamente desde el teclado móvil.
- **Controles de notificaciones** — Se añadieron ajustes de notificaciones por dispositivo, silenciamientos de conversaciones, horas de silencio y notificaciones de error en Configuración → Notificaciones, con Permitir en las notificaciones de aprobación (#221, gracias @dislight1123).
- **Trabajo delegado por bots** — Se añadió una línea en vivo por tarea bajo la respuesta para el trabajo que un bot delega, mostrando el progreso y permitiéndote responder preguntas en el chat.
- **Inicios de sesión guardados** — Se añadió el inicio de sesión automático con credenciales guardadas y códigos de un solo uso, gestionado en Configuración → Autenticación, sin que el modelo vea nunca los datos secretos.
- **Importación de inicios de sesión de Chrome** — Se añadió la importación de inicios de sesión guardados de Chrome, incluidos los cifrados vinculados a aplicaciones más recientes, en la página de Inicios de sesión rediseñada con un interruptor para guardar/mantener sesión iniciada.
- **Inicio de sesión desde tu correo** — Se añadió la apertura de enlaces de inicio de sesión y el llenado de códigos desde tu correo verificado, recordando qué proveedor de identidad utilizó cada sitio.
- **Inicios de sesión guardados en Chrome y Edge** — Se añadió la función para que Computer Use complete un inicio de sesión guardado en tu propio Chrome o Edge sin exponerlo al modelo.
- **Preparación de la caché de instrucciones** — Se añadió la preparación previa automática de la caché de instrucciones para modelos de Anthropic en Configuración → Contexto, aprendiendo tus hábitos de regreso y preparando los bots antes de las ejecuciones programadas.
- **Más conexiones de Google** — Se añadió la conexión de más cuentas de Google a Gmail, Calendar y Drive, eligiendo la cuenta por solicitud, con un aviso de inicio de sesión claro.

### Cambios

- Se modificaron los agentes para verificar una sola vez tras todas las ediciones en lugar de a mitad de tarea, ejecutar llamadas a herramientas independientes de forma conjunta y mantener breves las actualizaciones de progreso.
- Se reorganizó Configuración en cuatro secciones: Básico, Comportamiento de la IA, Integraciones y Soporte.
- Se modificó el menú Sesiones para permitir elegir qué secciones de la barra lateral mostrar.
- La escritura, el cambio de sesión y de pestaña, Buscar, Configuración, los paneles laterales, la terminal y Cambios se cambiaron para abrirse instantáneamente, con animaciones de estado más fluidas.
- Las aprobaciones de sesiones delegadas por bots ahora aparecen en cada chat que las esté esperando, con la misma redacción y teclas en cada tarjeta de aprobación.
- Las filas de sesiones y bots ahora muestran un triángulo ámbar para esperas de aprobación, un icono de pregunta para dudas y el recuento de tareas pendientes.
- Las sesiones de tareas de bots y los subagentes ahora llevan su propio punto de no leído, marcándose como leídos junto con el chat al que informan.
- Un teléfono vinculado ahora lee, previsualiza, descarga y abre archivos de la misma manera que el PC.
- El selector de archivos `@` ahora enumera primero las rutas poco profundas, se abre con el trabajo reciente y encuentra archivos en carpetas vinculadas (#228, gracias @reeves-ai-lch).
- Visualize ahora abre páginas desde cualquier carpeta local, nombrando las páginas de índice según su carpeta.
- La ventana emergente de uso y la barra de uso anclada ahora muestran cada límite como una línea sobre una barra de ancho completo.
- Se modificó la herramienta shell para admitir un directorio de trabajo opcional y rechazar pausas de 2 segundos o más.
- Se modificaron las ejecuciones de terminal de agentes y las páginas del navegador para mostrar su pestaña en el PC y en dispositivos vinculados, abriéndose directamente desde las líneas de transcripción.
- Browser Use ahora limita las páginas en segundo plano por sesión y las cierra al finalizar un turno.
- Las esperas de reintento ahora muestran un motivo fijo y una cuenta regresiva en vivo en lugar del texto del error sin procesar.
- Los chats de bots ahora no muestran tarjetas de archivos modificados bajo una respuesta, separan mensajes distantes y comparten una sola línea para el traspaso y la hora.
- La lista de idiomas ahora muestra el coreano con su propio nombre.
- La revisión periódica de Mixy ahora se ejecuta cada hora por defecto, pudiendo seleccionarse el intervalo en Configuración → Bots.
- Se modificó la aplicación móvil para conectarse directamente al PC cuando la red lo permite, recurriendo automáticamente al relé.
- Se modificaron los paneles laterales para compartir un mismo ancho, ajustable de 280 a 1160 píxeles.
- Se ajustó el dock lateral del teléfono para cerrarse deslizando en cualquier parte del panel, y se animaron con más fluidez las filas del cajón y el brillo del texto.

### Correcciones de errores

- Se corrigió la pérdida del diseño de paneles divididos al restablecer el almacenamiento local de la aplicación.
- Se corrigió el desplazamiento de bordes, divisores y colores de paneles al abrir o cerrar un panel lateral.
- Se corrigió la desaparición del contenido del cajón del teléfono mientras se desliza para cerrarse.
- Se corrigió que el bot anclado se desplazara del extremo derecho del cuadro de entrada tras cerrar un panel lateral y que los chats cayeran una línea al entrar.
- Se corrigió que la fila de un bot no girara ni mostrara puntos de no leído mientras sus sesiones de tareas trabajaban.
- Se corrigió que al hacer clic en una notificación de escritorio la barra lateral se quedara en la sesión anterior o no hiciera nada si la ventana estaba oculta.
- Se corrigió que al responder a una tarjeta de pregunta al final de un chat la transcripción dejara de seguir a la respuesta.
- Se corrigió que las sesiones de tareas creadas con un modelo explícito fallaran con "service is not defined".
- Se corrigió que la revisión periódica de Mixy se ejecutara mientras aún se utilizaba la aplicación de escritorio.
- Se corrigió que Computer Use escribiera en ventanas que se superponían solas y en campos de solo lectura o deshabilitados.
- Se corrigieron contraseñas guardadas de más de 4.096 caracteres que se truncaban y secretos de menos de cuatro caracteres que quedaban sin ocultar en los chats.
- Se corrigió la pérdida de un reintento en cola de un turno fallido y la elección de habilidad de una rutina tras reiniciar (#229, gracias @22nsuk).
- Se corrigió que la reanudación automática de cuota por SSH leyera la cuota del servidor en lugar de la del PC cuando este último mantenía la sesión (#232, gracias @22nsuk).
- Se corrigió que `Option`+`Left`/`Right` no se moviera por palabras en campos de texto en macOS (#230, gracias @wudys).
- Se corrigió que la selección de contexto del perfil de un agente no se conservara (#226, gracias @22nsuk) y que Cursor fallara por conflictos de contexto almacenado (#225, gracias @22nsuk).
- Se corrigió que una sesión de tareas en espera figurara como bloqueada y que no se pudiera volver a activar una cuenta de conector deshabilitada.
- Se corrigió la pérdida del reintento en errores de turno por caducidad de inicio de sesión y que el panel del navegador mostrara una página en blanco tras cerrar la última página.
- Se corrigió el error "This conversation has no such attachment." al hacer clic en un adjunto en conversaciones largas o compactadas.
- Se corrigió que el panel de agentes en el teléfono mostrara un título de Perfil duplicado sobre sus propias pestañas.
- Se corrigió que la vista Cambios del panel lateral tuviera el título Perfil después de haber abierto allí el perfil de un bot.
- Se corrigió que la lista de sesiones y el chat en teléfonos Android se congelaran y dieran saltos tras deslizar rápidamente la pantalla.
- Se corrigió que los encabezados de sección de la barra lateral permanecieran resaltados tras hacer clic, y que su indicador de carga se ocultara mientras se mostraba el botón de menú.
- Se corrigió que al compactar una conversación se descartaran las habilidades y reglas actuales en lugar de reconstruirlas a partir de fuentes activas.
- Se corrigió que Mixy apareciera por su cuenta tras una verificación de inicio fallida, leyera las revisiones periódicas y luego desapareciera (#243, gracias @Jichiro-S).
- Se corrigió que las sesiones existentes ignoraran la configuración de compactación actual y que las bifurcaciones se compactaran demasiado pronto (#237, gracias @22nsuk; #238, gracias @skywhale345).
- Se corrigió que los bots pidieran en el chat resolver un CAPTCHA o un paso de inicio de sesión en lugar de transferirte la página.

## v1.3.5 - 2026-10-24

Se agregaron reacciones con emojis, revisiones periódicas e inicio de sesión de modelos en servidores SSH, con conectores verificados de Google, deslizamientos de paneles en teléfonos y amplias correcciones.

### Nuevas funciones

- **Reacciones con emojis** — Se añadieron reacciones con emojis de bots a los mensajes de usuario con un selector en Configuración → General → "Reacciones".
- **Revisiones periódicas** — Se añadieron revisiones en segundo plano cada 30 minutos en Configuración → Perfil, donde su bot principal comprueba las sesiones activas y se activa solo cuando algo requiere atención.
- **Inicios de sesión en servidor SSH** — Se añadió la ejecución de modelos mediante los inicios de sesión de proveedores propios de un servidor SSH y la configuración de un archivo de clave privada al conectarse (#204).
- **Conectores de Google** — Se añadieron conectores integrados de Google Calendar y Drive con inicio de sesión verificado, que requieren todos los permisos y mantienen Gmail con contraseñas de aplicación.
- **Navegación por deslizamiento en el teléfono** — Se añadió el deslizamiento horizontal en cualquier parte del teléfono para abrir la lista de sesiones o el dock de archivos.

### Cambios

- Se modificaron las vistas previas de Office para renderizarse a través de Microsoft Office cuando falta LibreOffice, detectar instalaciones de inmediato y solicitar la contraseña de los archivos protegidos.
- Se modificaron programaciones, bots, salas y sesiones Lead para poder ser renombrados desde sus menús, manteniendo intactos los tiempos de ejecuciones únicas.
- Se modificó el almacenamiento de secretos en Linux para recurrir a archivos locales protegidos cuando no haya un llavero disponible, explicando por qué no se pueden leer las claves (#204).
- Se modificaron los chats de bots para mostrar intercambios con otras sesiones de forma integrada, y al hacer clic en el bocadillo del bot principal este se descarta.
- Se modificó la aplicación para abrirse más rápido al mostrar el chat y la lista de sesiones antes de que carguen los agentes, y volver a una sesión reciente ahora la muestra al instante.

### Correcciones de errores

- Se corrigió que los bots de sala desactivados continuaran tomando turnos, nombrándolos con claridad al dirigirse a ellos (#215).
- Se corrigió que las tarjetas de aprobación robaran el foco al escribir en el editor de mensajes, y se mostró una marca de espera de aprobación del navegador en la lista de sesiones del teléfono.
- Se corrigió que las salidas largas de herramientas en el teléfono no se cargaran mediante Mostrar salida completa, y que los chats abiertos se quedaran atascados en esqueletos de carga.
- Se corrigió que al cambiar de sesión se enviara un borrador en curso del editor de mensajes al chat equivocado (#217).
- Se corrigió que los menús contextuales y de fila se cerraran inesperadamente cada vez que un agente en segundo plano se actualizaba o se desplazaba la transcripción.
- Se corrigió que el inicio de sesión automático del navegador fallara ante desafíos CAPTCHA o bloqueos del worker, manteniendo una identidad de navegador consistente en las comprobaciones de Cloudflare.
- Se corrigió que los pares sustitutos de emojis rotos provocaran fallos en las solicitudes de modelos, y se aislaron las ventanas de cuota completa para bloquear solo los modelos afectados (#209).
- Se corrigió que los agentes finalizados se marcaran como cancelados al cerrarse, y se permitió editar definiciones directamente in situ (#211, #216).

## v1.3.4 - 2026-10-23

Se corrigieron el desplazamiento en teléfonos que se detenía o saltaba, las listas de modelos sin modelos de proveedores y el temblor de tablas durante la transmisión de respuestas.

### Correcciones de errores

- Se corrigió que un deslizamiento rápido en Android se detuviera a mitad en la lista de sesiones, también justo después de volver a la aplicación.
- Se corrigió que el desplazamiento hacia arriba en un chat en Android sufriera tirones o diera saltos a mitad de camino.
- Se corrigió que las tablas temblaran hacia los lados mientras se transmitía una respuesta en un chat de código.
- Se corrigió que el Stop de una sala no capturara la respuesta, aprobación o mensaje de un miembro que finalizaba justo después (#201).
- Se corrigió que las opciones elegidas en una tarjeta de preguntas se perdieran al responder desde el compositor (#202).
- Se corrigió que un subagente no se iniciara cuando su modelo se indicaba por su nombre visible (#203).
- Se corrigió que los agentes pidieran cerrar sus subagentes finalizados en lugar de cerrarlos ellos mismos.
- Se corrigió que las listas de modelos en el editor de agentes, el perfil del bot y el compositor no incluyeran modelos de OpenCode Go, OpenRouter y otros proveedores (#205).

## v1.3.3 - 2026-10-22

Se agregaron el ajuste de formato de hora de 12/24 horas, archivos adjuntos de Office en formatos antiguos y el plegado de textos largos pegados, con un desplazamiento más fluido en teléfonos, una compactación más estable y amplias correcciones en salas y bots.

### Nuevas funciones

- **Formato de hora** — Se añadió Configuración → General → "Formato de hora" (teléfono: Configuración → Pantalla) para mostrar la hora como Sistema, 12 horas o 24 horas.
- **Archivos adjuntos de Office antiguos** — Se añadió el envío de archivos `.xls`, `.doc` y `.ppt`; se convierten mediante LibreOffice cuando la función de Office está instalada (#163).
- **Textos largos pegados** — Se añadió el plegado de textos pegados de más de 1.000 caracteres en el editor y de mensajes enviados de más de 20 líneas tras "Ver más" (#186).
- **Todos en una sala** — Se añadió `@all` para dirigirse a todos los miembros de una sala y la posibilidad de nombrar a un miembro de la sala desde otra sesión para comunicarse con él (#164, #180).
- **Nueva tarea sin proyecto** — Se añadió `Ctrl+Alt+N` para abrir una nueva tarea que no esté vinculada a un proyecto (#185).
- **Todas las cuentas de uso** — Se añadió la opción de expandir todas las cuentas con sesión iniciada en el panel de uso y la barra de actividad.
- **Entrada de imágenes por modelo** — Se añadió la opción Auto/Activado/Desactivado para "Entrada de imágenes" en cada modelo de proveedor personalizado (#191).
- **Barra de objetivos** — Se añadieron un anillo de progreso, una barra compacta solo con recuento y una confirmación de detención integrada a la barra de objetivos.

### Cambios

- Se cambió la lista de sesiones para ocultar subagentes y sesiones archivadas; las sesiones de subagentes inactivas se archivan tras 3 días y se eliminan tras 30 (#165).
- Se cambió el cambio de modelo de un bot para que se aplique a sus chats abiertos a partir del siguiente turno (#166).
- Se cambiaron las aprobaciones de bots para solicitarse solo en los chats propios del bot, siguiendo los miembros de la sala las reglas de su chat principal (#167).
- Se cambió la apariencia de Mixy a ambas orejas caídas y una cola gruesa con la punta más clara.
- Se cambió la posición del bot principal a un único menú desplegable en Configuración, se añadió una ubicación libre y se muestra su foto subida (#178, #179).
- Se cambiaron las sesiones de agentes en la barra lateral para mostrar solo el nombre del modelo, y la sesión de tarea de un bot para mostrarse como una única tarjeta de resultado.
- Se cambiaron las respuestas de programación para aparecer palabra por palabra, nombrando los grupos de herramientas finalizados en tiempo pasado y la línea de estado al final.
- Se cambiaron los proveedores personalizados para mostrar su nombre registrado en los selectores de modelos, el uso, los workflows y los avisos.
- Se cambiaron los conectores con varias cuentas, como tres cuentas de Gmail, para mostrarse en una sola fila y con un único icono.
- Se cambió el toque en una notificación para abrir la sesión en su mensaje más reciente.
- Se cambiaron las pestañas del navegador en teléfonos para vincularse directamente en lugar de mostrar la guía de Añadir a la pantalla de inicio.
- Se cambió el icono de notificación de Android por el emblema de Mixdog.

### Correcciones de errores

- Se corrigió que el desplazamiento hacia arriba en el teléfono se detuviera a mitad o diera saltos al cargar mensajes anteriores.
- Se corrigió que los toques y arrastres no llegaran al panel del navegador al usar Mixdog de forma remota desde un iPhone o iPad.
- Se corrigió que los informes de agentes, resultados de herramientas y herramientas MCP tardías se perdieran tras compactar una conversación.
- Se corrigió que la conversación dejara de seguir una respuesta larga o cancelara el seguimiento al hacer clic en el texto.
- Se corrigió que el punto de no leído permaneciera en un chat que se estaba leyendo en un panel lateral.
- Se corrigió que al editar un mensaje anterior se perdieran sus archivos adjuntos y que los retrocesos ignoraran el historial posterior (#186).
- Se corrigió que las conversaciones abiertas no detectaran agentes habilitados o deshabilitados (#184).
- Se corrigió que las respuestas se detuvieran en el límite de salida y que un evaluador de nivel de razonamiento defectuoso permaneciera roto (#183).
- Se corrigió que un bot eliminado continuara su trabajo en salas y conversaciones (#180).
- Se corrigió que los bots eludieran el límite entre bots al pasar a través de tareas en segundo plano.
- Se corrigió que una copia de seguridad fallida de la configuración expulsara antes de tiempo copias de seguridad correctas (gracias @22nsuk).
- Se corrigió que Windows Computer Use perdiera elementos de pantalla durante una captura (#173, gracias @22nsuk).
- Se corrigió que la ordenación de memoria rechazara respuestas del clasificador que listaban rangos de filas (#170, gracias @134634623).
- Se corrigió el almacenamiento temporal (staging) de cambios de Git en archivos que no están en UTF-8 (#177).
- Se corrigió que la mascota no se mostrara cuando su imagen no tenía tamaño especificado.

## v1.3.2 - 2026-10-21

Se agregaron temas y skins con foto, la superposición del bot principal y el cambio de workflow y modo de delegación a mitad de conversación, con firma de código en Windows y amplias correcciones en compactación, aprobaciones y archivos adjuntos.

### Nuevas funciones

- **Temas** — Se añadió Configuración → Tema para elegir Sistema, Oscuro o Blanco, uno de cuatro skins con fotos en movimiento, una foto propia o un video corto, y la fuente y tamaño de texto en una sola pantalla.
- **Superposición del bot principal** — Se añadió el bot principal situado sobre el editor de mensajes de la aplicación de PC, mostrando respuestas en un bocadillo que pagina solo las respuestas largas; haz clic en él para enviar un mensaje, o clic derecho para tamaño, fijación de posición y configuración. Elígelo en Configuración → Bots.
- **Modelos alternativos** — Se añadieron modelos alternativos a Lead, al bot principal y a los perfiles de bots, pasando al siguiente modelo cuando uno alcanza su límite de uso.
- **Cambio de workflow y delegación** — Se añadió el cambio de workflow y modo de delegación desde el menú de modelos durante una conversación; se aplica a partir del siguiente turno solo a esa conversación.
- **Compactación inteligente** — Se añadió Configuración → Contexto → "Modelo de resumen de compactación" con Inteligente, Maintainer o Modelo de la conversación. Inteligente es la opción predeterminada.
- **Base de razonamiento automático** — Se añadió Configuración → General → "Base de razonamiento automático" para elegir el nivel sobre el cual trabaja Auto.
- **Generación de imágenes** — Se añadió la generación de imágenes en Studio con modelos de imagen de OpenRouter y NanoGPT.
- **Posición del panel lateral** — Se añadió una opción en Configuración → General para colocar el panel lateral a la derecha, abajo o automáticamente.
- **Diseño de la página de bots** — Se añadió la posibilidad de arrastrar bots para reordenarlos, mostrar u ocultar el bot principal, bots, salas y agentes desde el menú `…`, además de un lugar único para las tareas en ejecución.

### Cambios

- El instalador y la aplicación de Windows ahora cuentan con firma de código, lo que reduce las advertencias de seguridad de Windows y los falsos positivos de antivirus.
- Las aprobaciones de browser-use pasaron de ventanas del SO a tarjetas de aprobación en el chat, y las subidas de archivos ahora también solicitan confirmación.
- Las tarjetas de aprobación ahora muestran el bot solicitante y una pregunta de una línea, se rechazan con un solo clic y nunca se rechazan solas mientras esperan.
- Las solicitudes de aprobación de los subagentes ahora también aparecen en el chat principal, con "Abrir sesión" para ir directamente allí.
- Los perfiles de bots ahora enumeran los elementos configurados en "Permitir siempre" y permiten revertir cada uno con "Preguntar nuevamente".
- Las programaciones y los webhooks ahora preguntan una sola vez al guardarse y no vuelven a preguntar durante la ejecución; los pagos y la eliminación permanente nunca se ejecutan de forma desatendida.
- Un teléfono vinculado ahora solo puede restringir, nunca ampliar, los permisos y conectores de los bots.
- Un bot desactivado permanece en la página de bots como "Desactivado" para poder reactivarlo, y puede ocultarse de la barra lateral por separado (#153).
- Los subagentes ahora se despliegan haciendo clic en la cara o con clic derecho en "Mostrar subagentes" en lugar de una flecha.
- El selector de modelos eliminó el interruptor de "Razonamiento automático" y sitúa Auto en la parte superior de la lista de esfuerzo.
- El selector de modelos ahora se abre justo debajo de su fila, y los proveedores personalizados muestran el nombre asignado.
- Se ajustaron las salas de bots para que conversen de forma natural en lugar de coincidir entre sí todo el tiempo; sin un modelo Maintainer, cada bot mencionado responde una vez.
- Los mensajes entre bots ahora muestran el bot remitente y el receptor, y se limitó la interacción continua entre bots a un máximo de tres intercambios.
- Las notificaciones de respuesta de bots en PC y teléfono ahora usan el nombre del bot o de la sala como título.
- Se cambió el botón de Git del editor de mensajes para abrir la pestaña Git, donde "Crear PR", "Confirmar · empujar" y "Confirmar" tienen cada uno su propio botón "Ejecutar".
- La tarjeta de fin de tarea ahora muestra solo miniaturas de los archivos vinculados en la respuesta o abiertos en el panel lateral.
- Se cambió el desplazamiento para que la vista se mueva solo al desplazarse y vuelva a seguir las nuevas respuestas una vez que se llega al final; las respuestas largas que llegan de golpe comienzan desde su primera línea.
- Un servidor MCP lento retrasa la primera respuesta a lo sumo 3 segundos; las herramientas que se conectan más tarde quedan disponibles a partir del siguiente turno.
- Se cambiaron las respuestas en streaming para que aparezcan en pequeños pasos con un breve desvanecimiento en las palabras nuevas, de modo que el texto ya no aparezca en bloques bruscos.
- Se añadió la fijación de agentes en la página de bots desde el menú de clic derecho, y "Conservar agentes finalizados" en el menú `…` por 1 hora, 1 día, 7 días o Para siempre.
- Se añadió "Ilimitado" al borrado automático de sesiones inactivas.
- Se ajustó la línea de tokens y costo en la ventana del agente para reservar su espacio desde el inicio, evitando saltos en la vista.
- Se ajustó la guía de la herramienta de configuración para que la IA pueda establecer la línea de activación (`when_to_use`) al crear o editar una habilidad.

### Correcciones de errores

- Se corrigió que los chats de Anthropic con una imagen o PDF grande fallaran repetidamente con "attachmentReference: Extra inputs are not permitted".
- Se corrigió que adjuntar varios archivos PDF bloqueara el chat por exceder el contexto; los adjuntos grandes permanecen en este PC y solo se leen las partes necesarias (#150).
- Se corrigió que el texto enriquecido copiado de Word, Excel o un navegador se adjuntara como imagen (#135).
- Se corrigió que los archivos adjuntos sin enviar desaparecieran tras visitar otra sesión (#139).
- Se corrigió que el modelo y esfuerzo de razonamiento de Lead cambiaran cada vez que se abría una tarea nueva (#149).
- Se corrigió que Claude Opus 5.5 respondiera en inglés en lugar de coreano al final de tareas largas; las respuestas finales de Lead y de los bots ahora se entregan en coreano.
- Se corrigió que los archivos de configuración y cuenta se dañaran tras un apagado forzado y se perdieran inicios de sesión y ajustes; ahora se restauran a partir de la última copia correcta (#151).
- Se corrigió que la creación o edición de archivos en carpetas sincronizadas como NAVER MYBOX fallara con EPERM (#138).
- Se corrigió que la lista de modelos permaneciera vacía tras iniciar sesión en OpenCode Go (#141).
- Se corrigió que una instalación interrumpida del motor de code-tidy quedara atascada sin reinstalarse; ahora informa del error y reinstala por motor (#152).
- Se corrigió que guardar un proveedor personalizado con una lista de modelos lenta fallara por tiempo de espera.
- Se corrigió que iniciar una nueva tarea devolviera una pantalla en blanco.
- Se corrigió que la lista de subagentes finalizados desapareciera tras reiniciar la aplicación o el servicio en segundo plano.
- Se corrigió que los subagentes en tareas delegadas por el bot principal reportaran una respuesta provisional como resultado antes de finalizar.
- Se corrigió que las tareas en espera de aprobación aparecieran como bloqueadas o se cortaran por tiempo de espera.
- Se corrigió que los subagentes heredaran los ajustes de contexto, esfuerzo de razonamiento y velocidad del chat principal, ignorando la configuración de Maintainer.
- Se corrigió que una respuesta larga recibida de golpe se viera en blanco y tenue por un instante.
- Se corrigió que una entrada en cola detenida volviera a ejecutarse tras la recuperación (#142, gracias @22nsuk).
- Se corrigió que los trabajos de shell cuya salida nunca se confirmó se trataran como finalizados (#133, gracias @22nsuk).
- Se corrigió que las tareas en ejecución perdieran su protección cuando el registro del espacio de trabajo estaba dañado (#117, gracias @22nsuk).
- Se corrigió que los modelos de Cursor perdieran identificadores de llamadas a herramientas y las transferencias de herramientas bloqueadas nunca finalizaran (#156, gracias @22nsuk).
- Se corrigió que el indicador de escritura nunca terminara en las salas de bots y que los mensajes enviados a mitad de respuesta se perdieran.
- Se corrigió que el aviso "results omitted" no apareciera en el chat de un bot cuando se acumulaban muchos resultados de rutinas.
- Se corrigió que el contador de no leídos de la lista de bots contara también las llamadas a herramientas.
- Se corrigió que los avisos de finalización para otras sesiones no aparecieran mientras la aplicación estaba visible.
- Se corrigió que la lista de sesiones saltara en teléfonos cuando su orden cambiaba al desplazarse, y que las hojas de configuración en iPhone no se cerraran al tocar fuera.
- Se corrigió que los enlaces de correo electrónico en las respuestas no hicieran nada al hacer clic en ellos.
- Se corrigió que los hooks PreToolUse se omitieran en sesiones reabiertas más tarde, como en el turno de seguimiento de un agente (#161).
- Se corrigió que el inicio de sesión en GitHub se quedara bloqueado en "Iniciando el inicio de sesión en GitHub…" (#162).
- Se corrigió que el esfuerzo de razonamiento siguiera mostrando Auto después de elegir otro (#131).
- Se corrigió que el botón de pantalla completa de los videos en el panel lateral no hiciera nada (#160, gracias @Deno2026).
- Se corrigió que la aplicación mostrara "Object has been destroyed" al cerrar su ventana con la superposición del bot principal activada.
- Se corrigió que un comando de Git lento hiciera que la aplicación se reconectara a su servicio en segundo plano y perdiera brevemente las actualizaciones de la sesión en vivo.

## v1.3.1 - 2026-10-20

Un parche de estabilización para los problemas detectados desde 1.3.0, con un evaluador de esfuerzo de razonamiento actualizado.

Lamentamos que la actualización a 1.3.0 haya restablecido algunos datos de workflow para algunos usuarios.

### Cambios

- Se cambiaron los mensajes enviados durante una tarea en curso para que aparezcan en el chat de inmediato, con **Enviar ahora** hasta que se lean; la cola sobre el compositor desapareció.
- Se cambiaron las tarjetas de aprobación para acciones salientes para que aparezcan solo cuando un bot envía, publica o elimina; las sesiones de programación ya no preguntan.
- Se cambiaron el bot representativo y Lead para mantener modelos separados, y que enviar sin un modelo abra el selector de modelos en lugar de elegir uno automáticamente.
- Se cambiaron los bots y agentes para transferir adjuntos y archivos producidos al pasarse trabajo entre sí.
- Se cambiaron las tarjetas de visualize a una tarjeta por tarea, agrupando las páginas abiertas como miniaturas.
- Se cambiaron los cuadros de diálogo de confirmación, como el de eliminación, del valor predeterminado de Windows a cuadros que coinciden con el tema de la aplicación.
- Se eliminaron el selector de modelos y el indicador de contexto del compositor de las salas de bots.
- Se cambió GitHub para que ya no sea un conector; ahora usa directamente la CLI de GitHub con la sesión iniciada.
- Se ajustaron los avisos de error para mostrar un error claro en lugar del mensaje en bruto cuando un modelo no está disponible o una clave no es válida.
- Se ajustaron los estilos de salida para que las respuestas elijan párrafos, tablas o listas según el contenido.
- Se cambió el cálculo de tok/s del compositor para incluir la espera del primer token, coincidiendo con la ventana de Uso.
- Se cambió el esfuerzo de razonamiento automático para utilizar el evaluador de razonamiento automático v7, que coincide con las valoraciones de referencia más a menudo que la versión v6.

### Correcciones de errores

- Se corrigió el error al guardar las opciones de modelo de Lead con "model selection contains an unsupported field" (#132).
- Se corrigió que los chats de bots fallaran con "provider message prefix changed outside compaction".
- Se corrigió que el modelo de Lead quedara vacío tras actualizar a 1.3.0; ahora adopta el modelo utilizado por última vez en una tarea nueva, y los bots conservan el modelo con el que chatearon.
- Se corrigió que los agentes personalizados antiguos aparecieran como bots tras actualizar a 1.3.0.
- Se corrigió que la personalidad del bot representativo se filtrara en las sesiones de programación.
- Se corrigió que el bot representativo no informara de vuelta tras transferir trabajo a otra sesión; los informes ahora continúan después de un reinicio.
- Se corrigió que las sesiones de tareas de agentes creadas por el bot representativo se abrieran con un modelo vacío ("Seleccionar modelo").
- Se corrigió que al cambiar a la página de Bots se reemplazara el área principal con el chat del bot representativo.
- Se corrigió que el compositor no aceptara entradas después de eliminar una sala de bots.
- Se corrigió que los agentes no pasaran a su siguiente modelo cuando el primero alcanzaba su límite de uso.
- Se corrigió que el teléfono cargara indefinidamente cuando el PC conectado estaba apagado; ahora indica que no puede conectarse y permite reintentar (#134).
- Se corrigió que el desplazamiento en teléfonos se detuviera o saltara mientras se cargaban los mensajes anteriores.
- Se corrigió que el panel de visualize se abriera lentamente en el teléfono.
- Se corrigió que Gemini 4 Argon fallara con 404 al iniciar sesión con Antigravity.

## v1.3.0 - 2026-10-20

Se añadió un sistema de bots, compatibilidad con más conectores, como Gmail mediante contraseña de aplicación, y una mayor estabilidad del cliente.

### Nuevas funciones

- **Chats de bots** — Se añadieron chats de bots estilo mensajería con hilos propios persistentes, perfiles de bot personalizables y el bot representativo predeterminado Mixy.
- **Salas grupales** — Se añadieron salas grupales donde varios bots colaboran, con menciones `@`, archivos adjuntos dirigidos a los bots mencionados y coordinación ligera de supervisor usando el modelo Maintainer.
- **Tarjetas de aprobación para acciones salientes** — Se añadieron tarjetas de aprobación para enviar mensajes, correos, publicaciones, pagos y eliminaciones, mostrando detalles exactos antes de ejecutar nada.
- **Rutinas en chats de bots** — Se añadió la ejecución de programaciones y webhooks como turnos dentro del chat de su bot propietario.
- **Guía de configuración** — Se añadió una guía de configuración inicial con recomendaciones de modelos rol por rol y detección del plan de suscripción.
- **Conectores** — Se añadieron conectores para servicios externos, incluido Gmail con contraseña de aplicación, para que los bots trabajen con tus cuentas.

### Cambios

- Se cambió el compositor de PC a una barra de entrada de una sola línea que se expande con mensajes más largos.
- Se cambiaron las listas largas de sesiones y las transcripciones extensas para que se desplacen con mayor fluidez.
- Se cambiaron las vistas de diferencias de sesión para plegar líneas sin cambios y quitar los avisos de archivos faltantes.
- Se cambiaron las actualizaciones de la aplicación móvil para descargarse en segundo plano, con estado en Configuración y en la barra de actividad.
- Se ajustó el panel lateral de visualize para ampliarse en el mismo rango que el panel del navegador.
- Se cambiaron las rutinas para prescindir de campos propios de modelo y workflow y usar la configuración del bot propietario.

### Correcciones de errores

- Se corrigió que el desplazamiento de la transcripción en teléfonos se detuviera cuando una palabra en transmisión terminaba de desvanecerse durante un arrastre.
- Se corrigió que los mensajes en cola y sus adjuntos se perdieran u omitieran tras un reinicio (#119, gracias @22nsuk).
- Se corrigió que la configuración se restaurara desde una copia antigua cuando dos guardados coincidían en el mismo instante (#120, gracias @22nsuk).
- Se corrigió que los comandos de shell terminaran con procesos hijos aún en ejecución tras un inicio fallido o una cancelación (#124, gracias @22nsuk).
- Se corrigió que la búsqueda mostrara el mismo archivo dos veces con distintas formas de ruta (#118, gracias @22nsuk).
- Se corrigió el salto de la lista de sesiones al marcar, desmarcar como favorita o eliminar una sesión (#129, gracias @oh1701).

### Otros

- Se actualizaron las traducciones de la interfaz en todos los idiomas compatibles.

## v1.2.6 - 2026-10-18

El escritorio ahora consume menos recursos en reposo y cambia de sesión más rápido, los comandos de shell pasan a segundo plano tras 60 segundos, y la gestión de modelos y el inicio de sesión en OpenCode Go son nuevos.

### Nuevas funciones

- **Gestión de modelos** — Se añadió una página de Configuración para marcar modelos como favoritos y ocultarlos, además de un menú contextual en el selector de modelos.
- **Inicio de sesión en OpenCode Go** — Se añadió el inicio de sesión en OpenCode Go con tu cuenta de OpenCode; reemplaza la antigua clave de API.

### Cambios

- Se cambió el escritorio para usar menos CPU en reposo y cambiar de sesión más rápido.
- Se cambió la shell para pasar los comandos a segundo plano tras 60 segundos; los avisos de finalización ahora incluyen el código de salida y la salida.
- Se cambiaron las listas de proveedores para mostrar por qué los modelos no pudieron cargarse en lugar de una lista vacía, y se añadió un enlace a la clave de API en los proveedores conectados.
- Se cambió el archivado o la eliminación de una sesión ocupada para pedir confirmación primero (#109).
- Se cambiaron las respuestas para que sean más breves de leer y agrupen resultados, causas y decisiones; las tablas ahora se ajustan en lugar de desplazarse horizontalmente.

### Correcciones de errores

- Se corrigió que el backend se bloqueara bajo una gran carga de agentes y se reiniciara a sí mismo, deteniendo los agentes en ejecución.
- Se corrigió que la cancelación dejara procesos secundarios y servidores en ejecución (#115).
- Se corrigió que el texto pegado fuera difícil de leer o editar cuando era largo (#110), y al escribir un `/` simple en el compositor (gracias @oh1701).
- Se corrigió que el cuadro de diálogo de confirmación de shell empujara sus botones fuera de la pantalla (#114) y que las carpetas `.git` vacías bloquearan las tareas (#108).
- Se corrigió que los totales de uso de agentes omitieran los agentes cerrados (#99, gracias @22nsuk).
- Se corrigió la pérdida de archivos adjuntos durante la carga y que un agente fallido marcara toda la pestaña de su sesión como fallida.
- Se corrigió que cada turno fallara con "Workspace activity cannot be verified" después de que un bloqueo dañara el registro del espacio de trabajo.
- Se corrigió que los tiempos de espera de cuentas expiradas no se reintentaran (#106), que las copias de seguridad de la configuración perdieran los originales (#105) y que el historial de uso ilegible bloqueara los totales (#103), gracias @22nsuk.

## v1.2.5 - 2026-10-18

Los teléfonos ahora se conectan más rápido y sin ventanas emergentes, el escritorio ya no se ralentiza cuando se han ejecutado muchos agentes y las respuestas en streaming aparecen con mayor fluidez.

### Cambios

- Se cambiaron las conexiones del teléfono para que se reconecten automáticamente sin ventanas emergentes ni cuentas regresivas; solo aparece un pequeño punto durante una interrupción prolongada.
- Se cambiaron las respuestas en streaming para que aparezcan palabra por palabra con un desvanecimiento suave, sin saltos por Markdown incompleto; los bloques de código aparecen con su contenido.
- Se cambió el estado del agente para mostrar Done hasta que abras el resultado, y luego Idle.
- Se cambió el menú de ramas para abrirse desde un botón `…` o con clic derecho; en teléfonos, mantén presionada una rama.
- Se cambiaron las páginas de visualize en teléfonos para que se abran directamente sin el aviso Run, al igual que en el escritorio.
- Se ajustaron el panel de uso y el resumen de la isla del compositor para mantener su altura mientras se cargan los datos.
- Se cambió el código QR de instalación de Android para descargar la aplicación directamente.

### Correcciones de errores

- Se corrigió que los mensajes enviados y las respuestas no aparecieran en la conversación tras reiniciar la aplicación hasta que se volvía a abrir (#113, gracias @oh1701).
- Se corrigió que el escritorio se pausara alrededor de un segundo a la vez cuando existían más de 256 sesiones de agentes.
- Se corrigió que las solicitudes del teléfono quedaran esperando detrás de lecturas lentas de Git y de uso en el escritorio.
- Se corrigió que los teléfonos se desconectaran mientras el escritorio estaba ocupado, y que la primera conexión tras abrir la aplicación tardara más de 10 segundos.
- Se corrigió que los teléfonos se quedaran indefinidamente en "Allowed. Connecting…" o mostraran "Request expired" después de que la PC hubiera aprobado la conexión.
- Se corrigió que un teléfono volviera a solicitar aprobación al iniciar tras perder su inicio de sesión guardado.
- Se corrigió que los teléfonos parecieran conectados mientras la PC se reiniciaba, provocando que todos los mensajes se agotaran por tiempo de espera.
- Se corrigió que los teléfonos vinculados se desconectaran definitivamente cuando la PC no podía leer su identidad de conexión.
- Se corrigió que una comprobación lenta de ruta de archivo retuviera todas las demás solicitudes del teléfono.
- Se corrigió que el desplazamiento hacia arriba en conversaciones largas se detuviera mientras se cargaban los mensajes anteriores (#104).
- Se corrigió que la conversación volviera hacia abajo al desplazarse hacia arriba en el teléfono durante una respuesta en curso.
- Se corrigieron los iconos superpuestos en las tarjetas de archivos y los avisos repetidos de error de descarga.

## v1.2.4 - 2026-10-17

Actualización que incluye control de sesiones de agentes y asignación de modelos de respaldo, preparación automática de worktrees, optimización de la salida del harness y mejoras generales de rendimiento.

### 1. Mejoras en el harness: reducción de salida, estilos más limpios y estabilización general

- Se simplificaron los informes de finalización del agente y las tarjetas de preguntas, y se redujo la salida de las herramientas Git, búsqueda y GitHub para ahorrar tokens.
- Se estabilizó la limpieza de procesos de shell en segundo plano y herramientas externas, y se mejoraron los criterios de detección de agentes que no responden en tareas prolongadas.

### 2. Mejoras en la generación de medios

- Se aumentó la estabilidad de la generación de imágenes de ChatGPT, se añadió soporte para fondos transparentes y se permite fijar modelos preferidos según el tipo de medio.

### 3. Asignación de modelos de respaldo para agentes

- Se añadió compatibilidad con modelos de respaldo que se activan en orden si falla el modelo principal, y se permite especificar un modelo directamente al iniciar subagentes (#86).

### 4. Mejoras en worktrees

- Se añadió la instalación automática de paquetes y configuración del entorno al crear un nuevo worktree, y se mejoró la capacidad de respuesta del menú de ramas.

### 5. Estabilización de llamadas a herramientas por proveedor

- Se corrigieron los errores en el procesamiento del razonamiento de Claude en Antigravity, se añadió el seguimiento de uso y se reforzó la fiabilidad del razonamiento y las llamadas a herramientas en puertas de enlace personalizadas (#79, #94, gracias @22nsuk and @sukjong2002).
- Se estabilizaron la conexión y los reintentos de Antigravity, y se mejoró la ejecución de herramientas en entornos compatibles con Cursor y OpenAI.
- Se añadió la posibilidad de consultar el estado de los proveedores registrados en el PC directamente desde ventanas SSH remotas (#77, gracias @22nsuk).
- Se mejoró la compresión de solicitudes de Anthropic y ChatGPT con respaldo seguro para acelerar el inicio de las respuestas.

### 6. Renovación de la gestión de sesiones de agentes

- Se modificó para que los agentes completados permanezcan en el panel durante 1 hora y se restauraron el resumen de recuento de tareas por estado y los avisos de espera.

### 7. Gestión de sesiones por parte del agente principal

- Se añadió la capacidad de que el agente principal revise la lista y el contenido de otras sesiones y las gestione directamente enviando mensajes, cancelándolas o eliminándolas.

### 8. Optimizaciones de rendimiento remoto y de escritorio

- Las reconexiones remotas ahora recuperan rápidamente solo el contenido pendiente, y se mejoraron la fluidez de las respuestas y la velocidad de cambio de sesión en móviles.
- Se permite reabrir directamente las 2 sesiones más recientes en móviles y se solucionó el bloqueo en la pantalla de inicio.
- Se optimizaron los paneles de escritorio, la barra lateral, el cambio de sesión y las pantallas del editor y la configuración para abrirse más rápido y con mayor fluidez.

### 9. Mejoras en la descarga de la aplicación remota

- Se añadió la descarga en ZIP de carpetas excluyendo archivos innecesarios en la aplicación web remota y se amplió el rango de archivos descargables mediante enlaces de conversación.
- Se mejoraron el guardado de archivos móviles y la activación de notificaciones (el guardado de archivos en Android/iOS se aplica tras actualizar la aplicación).

### 10. Otras correcciones de errores y mejoras menores

- Se eliminaron los límites de llamadas y velocidad en las conexiones remotas a modelos por SSH (#101).
- Se reanudan automáticamente los Goals en pausa tras restablecerse el uso y se corrigieron varios errores en el panel de cambios y en la indicación del estado de comandos.
- Se corrigió el bloqueo del navegador interno en el inicio de sesión de Google y en los controles antibot (#102).

## v1.2.3 - 2026-10-16

Desde el lanzamiento, muchas más personas de las esperadas han estado usando Mixdog, y les estamos verdaderamente agradecidos. Algunas partes aún son inestables y las estamos solucionando lo más rápido posible. Sus problemas y solicitudes de extracción dieron forma a gran parte de esta versión. Si algo sale mal, háganoslo saber en **Configuración → Acerca de → Comentarios**.

¿Nuevo en el razonamiento automático? Un pequeño modelo de evaluación en tu PC elige la intensidad con la que el modelo piensa para cada mensaje y paso. Descubre cómo funciona y su rendimiento en Terminal-Bench 2.1 en [Esfuerzo de razonamiento automático](https://github.com/tribgames/mixdog/blob/main/docs/auto-reasoning-effort.md).

Se agregó el traslado de un chat a un worktree desde la isla del compositor, texto en streaming más fluido y un servicio en segundo plano más rápido y confiable.

### Nuevas funciones

- **Worktrees desde la isla** — Se agregó un segmento de rama a la isla del compositor que traslada un chat a un worktree, llevando o dejando los cambios no confirmados.
- **Tarjetas de preguntas** — Se agregó una tarjeta para las preguntas que un agente le hace, en la aplicación de escritorio y en la TUI.
- **`/btw`** — Se agregó `/btw` para hacer una pregunta rápida sin interrumpir la tarea actual.
- **Herramienta de sesión** — Se agregó una herramienta que permite al agente renombrar, compactar, bifurcar y mover la sesión actual (#14, gracias @hyeon1035298).
- **Varias PC en Android** — Se agregó el cambio entre hasta 16 PC guardadas en la aplicación de Android (#83, gracias @yupguni).
- **Recuperar ediciones interrumpidas** — Se agregó un panel de recuperación que muestra las ediciones de archivos interrumpidas por una caída y las restaura o descarta de forma segura (#60, gracias @22nsuk).

### Cambios

- Se cambiaron las respuestas en streaming para que aparezcan de forma fluida a medida que se escriben en lugar de ráfagas línea por línea.
- Se cambiaron la acción de salir, los chats nuevos y el panel de Cambios para que respondan mucho más rápido.
- Se cambiaron los esquemas de herramientas MCP para que se conviertan según cada proveedor, de modo que las herramientas que funcionan en otras aplicaciones funcionen en Mixdog; una herramienta rota se omite con un aviso.
- Se cambiaron los totales de uso para que permanezcan ocultos cuando un proveedor no informó el uso de cada llamada (#90, #91, gracias @22nsuk).
- Se cambió el traslado de cambios a un worktree para rechazar archivos que Git oculta de status, evitando perder ediciones.
- Se cambiaron las copias de seguridad de la configuración para que permanezcan en cada perfil, de modo que la configuración de un perfil nunca sea sobrescrita por otro.
- Se cambió la franja de versiones de Visualize a un menú de Versiones, y se agregaron el renombramiento de pestañas mediante doble clic y el resaltado de comandos con barra.
- Se cambiaron los iconos de los proveedores por los logotipos oficiales.
- Se cambió el razonamiento automático para que también se ejecute en las rutas de inicio de sesión de ChatGPT.

### Correcciones de errores

- Se corrigió que los modelos de Claude en Antigravity fallaran con HTTP 400 debido a los esquemas de herramientas (#80, gracias @ProofPage).
- Se corrigió que el botón de Nueva rama en el chat no hiciera nada (#85, gracias @oh1701).
- Se corrigió que los agentes recién iniciados no vieran las herramientas MCP en su primer turno (#88, gracias @oh1701).
- Se corrigió que el servicio en segundo plano se congelara al eliminar sesiones y que las sesiones eliminadas o sus pestañas volvieran a aparecer.
- Se corrigió que la base de datos a veces permaneciera abierta tras salir de la aplicación.
- Se corrigió que el primer mensaje tras cambiar el modelo de un chat fallara con "Session state changed unexpectedly".
- Se corrigió que el botón Atrás de Android no cerrara el panel lateral derecho.
- Se corrigió que el nombre de rama de la isla apareciera tarde y desplazara el diseño, y que las filas de shell parpadearan al finalizar un comando.
- Se corrigió que el panel lateral permaneciera abierto tras cerrar su última pestaña y que el panel de Visualize permaneciera contraído al abrirse un elemento visual.
- Se corrigió que los interruptores de proveedores para desarrolladores aparecieran desactivados tras activarlos y que los errores de proveedores personalizados mostraran mensajes internos.
- Se corrigió que la transcripción saltara cuando el compositor cambiaba de altura.

### Otros

- Se corrigió un error de compilación de escritorio (#89, gracias @22nsuk).

## v1.2.2 - 2026-10-14

Se agregaron inicio de sesión explícito mediante OAuth para MCP, cambio de modelo en el lugar y un banner de cuota de una sola línea.

### Nuevas funciones

- **Inicio de sesión en MCP** — Se agregó inicio de sesión explícito mediante OAuth para servidores MCP con estado, diálogo de inicio de sesión compartido, pegado remoto y comandos TUI (#74, gracias @oh1701).
- **Cambiar modelo en el lugar** — Se agregó el cambio de modelo en el chat sin iniciar una nueva sesión, y Bifurcar en el menú de sesión (#73, #52, gracias @grapefruit0205).
- **Banner de cuota** — Se agregó un banner de una línea sobre el compositor al alcanzar un límite; Reanudar reserva la siguiente ejecución para la hora de reinicio.
- **Menú de archivos** — Se agregó un contador de archivos en la isla que rastrea cambios no confirmados de la sesión, con Ver cambios y Eliminar historial.
- **Tamaño de texto del chat** — Se agregó un ajuste del tamaño de texto del chat por dispositivo.

### Cambios

- Se cambiaron los reintentos de proveedores para respetar los límites y tiempos de espera propios de cada proveedor, mostrando el tiempo restante con opción de cancelar.
- Se cambiaron los mensajes de error para indicar la causa y el siguiente paso, y ocultar Reintentar cuando reintentar no sirva de ayuda.
- Se cambiaron los comandos de shell para permanecer en primer plano durante 10 segundos por defecto, hasta 30 segundos, antes de pasar a segundo plano.
- Se ajustaron la aplicación de escritorio, el razonamiento automático y el servicio en segundo plano para usar menos sondeos, renderizado y memoria en sesiones largas.

### Correcciones de errores

- Se corrigió que el servicio en segundo plano se congelara entre uno y dos segundos cada 30 minutos.
- Se corrigió que se perdieran los avisos de finalización de agentes al cancelar un turno que ya tenía salida.
- Se corrigió que la isla del compositor mostrara agentes en ejecución como inactivos o terminados.
- Se corrigió que el cambio de sesiones se detuviera al esperar los escaneos de cambios de otras sesiones.
- Se corrigió que los diálogos de página del navegador salieran del panel, la confirmación de salida no se completara y los atajos de copia del navegador fallaran.
- Se corrigió que fallara el almacenamiento en caché de instrucciones en proveedores personalizados de Responses y que los proyectos de sesión heredados no coincidieran con la barra lateral (#70, #75, gracias @sukjong2002).
- Se corrigió que las tablas en streaming parpadearan, la transcripción saltara mientras un turno trabaja y la tarjeta de cuota permaneciera tras cambiar de proveedor.

### Otros

- Se eliminaron helpers sin usar (#67, gracias @22nsuk).

## v1.2.1 - 2026-10-14

Se añadió la importación de conversaciones de Codex y Claude Code, el proveedor Command Code y menciones de habilidades con `$`, y se corrigió la observación de entrada de Computer Use, los scripts de habilidades, el razonamiento automático y varios fallos de sesiones.

### Nuevas funciones

- **Importar conversaciones** — Se añadió Configuración > General > Importar conversaciones para traer chats de Codex y Claude Code de este PC a Mixdog.
- **Command Code** — Se añadió Command Code como proveedor para iniciar sesión con tu cuenta de Command Code.
- **Políticas de cambio de cuenta** — Se añadieron Manualmente, Cambiar al llegar al límite y Más margen primero para proveedores con varias cuentas.
- **Menciones de habilidades con `$`** — Se añadió `$` en el editor de mensajes y la TUI para elegir una habilidad y aplicarla a ese mensaje.
- **Barra de uso de 5 horas** — Se añadió una opción en el menú de uso que muestra una barra de 5 horas junto al período más largo en la barra lateral (#66).
- **Tarjetas de comentarios de visualización** — Se añadieron tarjetas en el compositor para fijaciones, selecciones y ajustes en cola, así como pines en imágenes, fotogramas y regiones.
- **Cerrar Goal** — Se añadió un botón para descartar un Goal finalizado.

### Cambios

- Se cambiaron los servidores MCP de plugins de Claude Code y Codex para conectar automáticamente sin paso manual, y se añadió la carga de habilidades de plugins (#58).
- Se cambió la lista de sesiones para cargar desde una base de datos local y cachés para abrir más rápido.
- Se cambiaron las habilidades en servidores SSH para enrutar llamadas a modelos a través de tu PC, sin requerir credenciales en el servidor.
- Se cambiaron las menciones de archivos con `@` para listar las carpetas primero.
- Se cambiaron Muse Code y MiMo para mostrar sus propios iconos.
- Se cambiaron las miniaturas de imágenes enviadas para cargarse como vistas previas a escala reducida en el PC y teléfonos vinculados.
- Se ajustaron la carga de herramientas MCP, búsquedas de archivos y guardados de cuenta para no bloquear el servicio en segundo plano en sesiones largas.
- Se ajustó la marca de progreso de Goal para mostrar siempre cinco celdas.
- Se ajustó la isla del compositor para situarse 12px sobre la tarjeta de mensaje y se restauraron las líneas de actividad de herramientas de 14px.

### Correcciones de errores

- Se corrigió que Computer Use quedara no disponible con "foreground input observation is unavailable"; la entrada perdida cuenta como entrada de usuario, la observación se recupera sola y el diagnóstico indica la causa (#66).
- Se corrigió que añadir un servidor SSH en la app instalada se quedara indefinidamente en "Conectando…" empaquetando el archivo de bloqueo del servidor (#69, gracias a @victorwon2001).
- Se corrigió que los enlaces del chat abrieran el navegador interno en una página `about:blank` en blanco en lugar del enlace (#63).
- Se corrigió que scripts de habilidades integradas, incluido el validador, fallaran en algunas instalaciones y shells (#62).
- Se corrigió que nuevas tareas que recordaban un flujo eliminado iniciaran con Default (#64).
- Se corrigió que el razonamiento automático no se aplicara en rutas de Claude en 1.2.0 y que un juicio lento provocara tiempos de espera en los siguientes.
- Se corrigió que proveedores de Gemini, Anthropic, OpenAI y compatibles con OpenAI no listaran modelos al añadir la clave tras el inicio.
- Se corrigió que un segundo mensaje enviado justo tras iniciar una nueva tarea abriera una sesión independiente.
- Se corrigió que el desplazamiento rápido hacia arriba en teléfonos se detuviera abruptamente y saltara lejos en el siguiente toque.
- Se corrigió que el editor de renombramiento se cerrara al instante para sesiones listadas tanto en una carpeta de proyecto como en Recientes.
- Se corrigió que las miniaturas mostraran la imagen incorrecta en conversaciones restauradas con varias imágenes.
- Se corrigió que los comandos de hook heredaran la configuración de runtime interna de Mixdog.
- Se corrigió que las ejecuciones headless, como llamadas a modelos desde scripts de habilidades, no pudieran usar Muse Code o MiMo.
- Se corrigió que el diálogo de confirmación no apareciera al eliminar un servidor MCP o plugin.
- Se corrigió que el runtime de ONNX no cargara en PC con Windows sin el runtime de Visual C++, incluyéndolo ahora con la app.

### Otros

- Se revisaron las traducciones en los 11 idiomas.
- Se eliminaron helpers sin usar y se formatearon las pruebas de escritorio (#68, gracias a @22nsuk).

## v1.2.0 - 2026-10-13

Esta versión presenta el panel de cambios y tarjetas de cambios por turno con controles de deshacer y reaplicar por turno, mantiene visible el historial anterior tras la compactación y añade una herramienta de visualización integrada para prototipos interactivos y diagramas. Los flujos remotos se amplían con conexiones SSH a servidores, sesiones aisladas con worktrees de Git, gestión de terminales en segundo plano y descargas directas de archivos en teléfonos vinculados. La interfaz también ofrece mayor contraste, desplazamiento más fluido en dispositivos móviles y una organización flexible de sesiones.

### Nuevas funciones

- Tras compactar una conversación, los mensajes anteriores, las tarjetas de herramientas y los diffs permanecen legibles sobre un divisor "Conversación compactada" en lugar de desaparecer. Se conservan solo para visualización (nunca se envían al modelo), se vuelven a cargar al desplazarse hacia arriba tras reiniciar, utilizan hasta unos 32 MB por sesión (eliminando primero los más antiguos), filtran valores confidenciales como el resto del historial y se eliminan con la sesión; las sesiones continuadas se enlazan en vez de duplicarse. Deshacer, reaplicar y reintentar no están disponibles para turnos previos a la compactación.
- El nuevo panel de cambios ofrece una vista desplazable única con los diffs de todos los archivos modificados y pestañas laterales: la pestaña "Cambios" muestra todos los archivos, mientras que al hacer clic en un archivo dentro de una tarjeta de turno se abre solo su pestaña. Funciona sin Git mediante los registros de cambios de la sesión, resalta sintaxis, ajusta líneas largas sin desplazamiento horizontal, pliega o despliega archivos al hacer clic en cualquier parte de su fila, abre archivos en pestaña con `↗`, deshace cambios de archivo con `↶` y muestra archivos fuera del proyecto en modo de solo lectura con su ruta completa en la descripción emergente. Al cerrar la última pestaña se cierra el panel.
- Una tarjeta de cambios debajo de cada turno muestra el número de archivos modificados, un resumen de líneas diff con +N −N, un botón para ver cambios y la lista de archivos editados.
- Las tarjetas de herramientas rediseñadas muestran el cambio realizado por cada edición individual en lugar del total acumulado del turno, renderizado en la misma vista diff del panel de cambios, e indican líneas añadidas y eliminadas mientras la herramienta sigue ejecutándose.
- Una herramienta integrada de visualización genera maquetas de proyectos y diagramas en línea (Mermaid, SVG, ECharts, HTML y Markdown) en pestañas dedicadas del panel lateral. Permite inspeccionar elementos, capturar errores de página, dejar comentarios fijados con selecciones de datos para el siguiente mensaje, comparar y restaurar versiones y exportar diseños a PNG o PDF.
- Las sesiones con worktrees de Git permiten trabajar en ramas aisladas sin modificar el entorno actual. Un selector de rama sobre el editor de mensajes permite elegir o crear una nueva rama en un worktree al iniciar una tarea, con fusiones protegidas que evitan residuos de conflictos.
- Conéctate a servidores remotos mediante SSH desde Configuración > Conexión. Mixdog se instala automáticamente en el servidor, se abre en su propia ventana con un panel de puertos con reenvío de puertos, explorador remoto de archivos y terminales, y reenvía las llamadas a modelos a través de tu PC para no alojar credenciales en el servidor.
- Los teléfonos vinculados ahora pueden descargar y compartir archivos producidos por el asistente y elementos multimedia generados directamente desde los enlaces del chat, con progreso de transferencia, reintentos y cancelación (se guarda en Descargas en Android y mediante la hoja para compartir en iOS; con la próxima actualización de la app para Android o compilación de iOS) (#40). El acceso desde teléfonos vinculados se restringe estrictamente a proyectos registrados y archivos producidos en esa sesión.
- Los comandos de shell en segundo plano se pueden detener directamente desde la aplicación o de forma remota. Los comandos finalizados permanecen listados hasta descartarse en lugar de desaparecer al instante, y el panel de tareas del editor de mensajes se expande en línea para mostrar comandos activos junto a los agentes con recuento acumulado de tokens y llamadas a herramientas.
- Mueve sesiones a otro proyecto desde el menú lateral o arrastrando y soltando sin cambiar de ubicación la carpeta en disco; las sesiones situadas en subcarpetas y worktrees de un proyecto se agrupan automáticamente bajo dicho proyecto.
- Los paneles laterales en teléfonos (navegador, terminal, cambios y vista previa) cuentan con el mismo encabezado que en PC: pestañas, menú para cambiar de panel y botón de cierre. En el navegador del teléfono, `+` abre una nueva pestaña en el panel lateral de esa sesión, y las pestañas se alternan y cierran igual que en PC (requiere la app de PC actualizada).
- Las imágenes enviadas en el chat conservan sus miniaturas tras reiniciar la app, y las tarjetas de archivos HTML y de visualización muestran una previsualización real de la página renderizada localmente en un entorno aislado sin acceso a red para archivos dentro del proyecto.
- El panel del editor de mensajes enumera los agentes en ejecución con el mismo formato que la ventana de agentes, y oculta automáticamente la sección de terminal cuando no hay shells activos en segundo plano.
- Al cerrar la última pestaña de terminal, navegador o archivo se cierra automáticamente el panel lateral, y abrir el terminal de nuevo inicia una pestaña limpia (basado en #49 por @moveju112).
- Las carpetas de proyectos y las secciones de la barra lateral permanecen abiertas por defecto y recuerdan su estado contraído, mientras que seleccionar una sesión dentro de una carpeta contraída la abre de forma automática. Las sesiones también pueden reordenarse arrastrando o clasificarse por actividad reciente.
- La aplicación para Android ahora puede buscar actualizaciones en segundo plano, descargar, verificar firmas e instalar nuevas versiones directamente (con la próxima actualización de la app para Android).
- El razonamiento automático ahora puede configurarse individualmente por ruta de modelo en los ajustes de ruta y deshabilitarse en automatizaciones con `+noauto`. En Configuración > Conexión, también puede asignar apodos locales personalizados a los dispositivos remotos vinculados.

### Cambios

- Colores de acento más definidos y mayor contraste de texto; los encabezados de tarjetas de herramientas y turnos emplean un gris sutil con recuadros delineados; el código en línea se muestra como fichas grises y las citas con una barra lateral izquierda; el texto seleccionado y los números de línea en diffs cumplen con un contraste de 4.5:1 en ambos temas.
- El panel lateral se abre sin sombra y oscurece la pantalla de fondo en un 40%.
- El selector de rama y worktree sobre el editor de mensajes aparece únicamente en proyectos Git y antes de comenzar la conversación.
- El recuento de archivos modificados en el panel del editor de mensajes ahora cubre toda la sesión en lugar de restablecerse después de cada turno.
- El control de visualización se retiró del encabezado del panel; las visualizaciones se abren automáticamente o desde su tarjeta en la conversación.
- El anillo de contexto se abre únicamente al hacer clic, no al pasar el cursor (#48).
- En teléfonos, la tecla Enter inserta un salto de línea; el envío se realiza mediante el botón.
- Los mensajes se desvanecen gradualmente bajo el editor de mensajes y el panel de estado en lugar de cortarse abruptamente.
- Los archivos externos al proyecto muestran su nombre con la ruta completa en la descripción emergente en lugar de una insignia.
- Desplazamiento más fluido, especialmente en Android: la conversación se redibuja como máximo una vez por fotograma, el indicador de carga se anima en la GPU, la posición de desplazamiento se guarda al detenerse, los toques táctiles ya no se bloquean y el desvanecimiento bajo el editor de mensajes no repinta la lista completa.
- Las llamadas a herramientas MCP aplican límites de tiempo de ejecución (120 segundos por defecto) sin bloquearse ni reintentar solicitudes canceladas, informan de fallos de procesos stdio con detalles del error y admiten paginación para listas extensas de herramientas.
- Limpieza automática se ejecuta en sesiones inactivas antes de que las finalizaciones en segundo plano reactiven la conversación.
- En macOS, al iniciar la app de escritorio se agregan los directorios de Homebrew a `PATH` sin descartar entradas previas.
- El terminal remoto en móviles incluye una barra de teclas dedicada con modificadores y teclas de navegación (con la próxima actualización de la app para Android o compilación de iOS).

### Correcciones de errores

- Al hacer clic en un enlace en el chat se abría un navegador interno en blanco; la página ahora se carga correctamente y en teléfonos el navegador se abre a pantalla completa (#41).
- El indicador de pensamiento permanecía en inglés hasta que se cargaba el idioma de la aplicación; se corrigió la animación de brillo en teléfonos.
- La tarjeta de turno, el panel del editor de mensajes y el panel de cambios podían mostrar discrepancias en el recuento de archivos modificados.
- El primer desplazamiento hacia arriba en conversaciones largas podía saltar de posición.
- Al cerrar la última pestaña del terminal se creaba una nueva pestaña y parpadeaba (#49).
- La lectura de archivos ya no devuelve contenido obsoleto ni declara rangos de líneas que no se entregaron realmente, incluso al sobrescribir un archivo grande en el mismo lugar con idéntico tamaño (#54, gracias a @22nsuk).
- El guardado de archivos y la recuperación por lotes conservan la codificación de texto, rechazan guardados con pérdida, protegen búferes modificados durante conflictos de lectura y rastrean escrituras por lotes manteniendo permisos y mayúsculas de rutas (#39, gracias a @22nsuk).
- En macOS, `Cmd+Up` y `Cmd+Down` desplazan el cursor dentro de campos de texto en lugar de activar accesos directos de navegación del espacio de trabajo.
- Los archivos de configuración y estado que comienzan con una marca de orden de bytes (BOM) se cargan sin errores en lugar de fallar o reinicializarse.
- Al iniciar sesión con OpenAI se conserva la lista completa de modelos disponibles en lugar de ocultar modelos inadvertidamente.
- En Linux, pegar o leer una imagen provocaba el cierre inesperado del servicio en segundo plano de Mixdog y cancelaba el turno en curso; las imágenes ahora se procesan mediante una compilación de la biblioteca de imágenes compatible con dicha plataforma (#56, #57, gracias a @cronoboris).
- Tras un cierre anormal de Mixdog (apagado de Windows, instaladores, finalización desde el Administrador de tareas), la app podía fallar en cada acción con el error "daemon session endpoint is unavailable" y no mostrar conversaciones hasta eliminar un archivo de bloqueo residual; ahora reconoce el bloqueo obsoleto y se recupera automáticamente. Un archivo ilegible en la carpeta temporal tampoco impide el inicio del servicio en segundo plano, y si aún no puede iniciarse, los detalles del error muestran la causa real y la ubicación de los registros.

### Otros

- Se revisaron las traducciones de cadenas nuevas y modificadas en los 11 idiomas compatibles.
- Publicación de resultados de evaluación sin procesar para DeepSeek V4.1 Flash en Terminal-Bench en 89 tareas comparando Mixdog frente a DSH (#43), y adición del perfil completo de evaluación de GPT-6.1 Sol.
- Iconos de la aplicación móvil actualizados para coincidir con el diseño de titanio del escritorio (con la próxima actualización de la app para Android).

## v1.1.2 - 2026-10-12

El aviso «Novedades» ahora aparece tras una actualización aunque se haya perdido el almacenamiento local de la aplicación, espera a que se cierre la bienvenida o el recorrido inicial y ya no reaparece después de volver a una versión anterior.

La guía de inicio ya no reaparece para los usuarios existentes tras perder el almacenamiento local o actualizar la aplicación.

El uso de Muse Code y MiMo ahora aparece en su propia fila de la barra lateral en lugar de mostrarse como Grok.

La velocidad Ultrafast se muestra en naranja en las etiquetas de modelo, incluidas las filas de agentes del panel lateral.

En la isla del compositor, al hacer clic en el segmento de archivos se abre la lista de archivos modificados en el panel lateral derecho cuando cambiaron varios archivos (con un solo archivo modificado se sigue abriendo su diff). Los segmentos de agentes y shell también abren sus listas en el panel lateral, con el formato de la barra lateral Agentes y navegables con el teclado.

Las filas de herramientas ya no muestran el destello de luz mientras se ejecutan.

Añadir un servidor MCP desde el cuadro de diálogo de añadir ahora lo crea, y un nombre que ya existe se rechaza en lugar de sobrescribir el servidor existente.

En Linux, «Permitir» para el acceso de entrada de Computer Use ahora comprueba el acceso real a `/dev/uinput`, lo repara cuando hace falta y explica qué hacer si sigue fallando: cerrar sesión y volver a iniciarla, añadir tu usuario al grupo `input` o habilitar el módulo uinput que falta (#32).

## v1.1.1 - 2026-10-12

Continuar una sesión tras cambiar su modelo ("Continuar en <modelo>") y reintentar un turno fallido ("Reintentar") ya no fallan con "submit options contains an unsupported field."

Muse Code (Meta) está disponible como proveedor por suscripción: inicia sesión con un código de dispositivo en tu navegador y consulta tu uso continuo y semanal directamente en Mixdog.

El inicio de sesión de MiMo (Xiaomi) está disponible en Configuración → Opciones de desarrollador, junto con Cursor y Antigravity (desactivado de forma predeterminada).

El nuevo ajuste "Archivos de instrucciones" en Configuración → General puede incluir automáticamente en las sesiones nuevas las reglas de AGENTS.md / CLAUDE.md de tus carpetas personales (~/.codex y ~/.claude) y de la carpeta del proyecto. Puedes elegir AGENTS.md, CLAUDE.md, Todos o Desactivado. Está desactivado de forma predeterminada; como estos archivos se consideran de confianza como instrucciones, actívalo solo en repositorios en los que confíes.

Daybreak Blue es ahora un interruptor por ruta bajo "Razonamiento automático" en los modelos compatibles, según la lista de modelos del proveedor. El modelo Blue independiente se retira, y las rutas existentes pasan a un modelo compatible con Blue activado.

- El evaluador de razonamiento automático v6 se instala automáticamente tras actualizar. Es EmbeddingGemma 2 ajustado únicamente para juzgar el esfuerzo de razonamiento, y evalúa tanto las solicitudes como los pasos de herramienta de los agentes. Con los mismos 12,029 elementos reservados es más preciso que Jev 1.13 (nivel exacto 78,5 % frente a 72,7 %; dos o más niveles de diferencia 0,6 % frente a 1,4 %) y decide en unos 115 ms en tu PC. Detalles: `docs/auto-reasoning-effort.md`

El razonamiento automático ahora aparece como "Auto" en todos los lugares donde se muestran el modelo y el esfuerzo, incluidos la barra lateral de agentes, los workflows, las programaciones y los webhooks. La línea de estado de trabajo muestra el esfuerzo que Auto eligió realmente, traducido a tu idioma (por ejemplo, "Pensando (medium)").

Se ha rediseñado la isla del compositor sobre el campo de mensaje. Los objetivos muestran un icono de estado, indicadores de progreso por tarea y "En curso"; los agentes, los shells y los archivos modificados se cuentan por separado con sus propios iconos; y los agentes que esperan tu aprobación muestran "Esperando aprobación" y un contador "Requiere tu atención" en lugar de parecer ocupados. Al hacer clic en un agente se abre su sesión, el tiempo transcurrido del agente se cuenta desde el turno actual y no desde su creación, y la isla permanece un momento al terminar el trabajo en lugar de desaparecer parpadeando. El panel de agentes también marca los agentes que esperan aprobación.

Tus propios mensajes ya no muestran "desde este PC"; la atribución del dispositivo aparece solo en los mensajes enviados desde otros dispositivos.

La ventana de uso se abre al instante con tus últimas cifras mientras las más recientes se actualizan en segundo plano.

La actualización automática de macOS ya funciona. Las versiones anteriores no incluían el canal de actualizaciones de macOS, por lo que las instalaciones en Mac no podían actualizarse solas.

El aviso de novedades tras actualizar ya no se pierde si no llega a mostrarse; solo se marca como visto cuando realmente se ha mostrado.

La página de ajustes de Conexión ya no salta al abrirse, y el botón "Usar" de "Créditos de reinicio" en el teléfono es más compacto.

Las rutas de herramientas como /C:/… ahora se aceptan, edit admite old_str / new_str como alias, se entienden varias rutas unidas en una sola cadena (dentro del proyecto) y los mensajes de error son más claros.

Los comandos de shell en segundo plano de larga duración, como los servidores de desarrollo, ya no bloquean los nuevos comandos de shell.

Los archivos temporales se limpian de forma más segura, y las tareas nuevas ya no se notifican como fallidas cuando solo falla el guardado del título automático.

Mixdog Desktop ya funciona en Linux como AppImage o paquete .deb, para x86_64 y arm64 (glibc 2.31 o posterior; Ubuntu 20.04, Debian 11 y posteriores), y se actualiza automáticamente. En GNOME con Wayland, Computer Use captura pantallas mediante la extensión de GNOME Shell de Mixdog incluida, muestra su indicador de «en uso» en el shell sin quitar el foco a la ventana controlada y se detiene con Ctrl+Alt+Esc; tras instalar la extensión por primera vez, cierra sesión y vuelve a iniciarla una vez.

Mixdog para Android 0.1.12 incluye una nueva vinculación: en tu PC, abre Configuración > Conexión > Teléfono, escanea el código QR para instalar la app, introduce en la app el código de 6 dígitos que se muestra allí y permítelo en tu PC. Además, corrige que el editor de mensajes quedara oculto tras el teclado en Android 15.

## v1.1.0 - 2026-10-11

- Una nueva opción Teléfono en Configuración > Conexión muestra un código QR para instalar la app móvil de Mixdog (disponible en iPhone mediante la beta de TestFlight y en Android como APK). Una vez instalada, la vinculación se completa introduciendo un código de 6 dígitos en la app y aprobándolo en tu PC de escritorio.

- La aplicación web ahora puede recibir notificaciones push de todos los PC vinculados, manteniéndote informado sobre las tareas completadas y las respuestas del modelo en todos tus equipos.

- Los archivos Markdown ahora ofrecen vistas de Vista previa, Enriquecido y Código fuente, junto con un esquema y vista previa lateral. El editor enriquecido guarda los cambios directamente en el archivo preservando el frontmatter, los saltos de línea y el formato intacto, con detección de conflictos y copias de seguridad si el archivo cambia externamente.

- Los proyectos registrados en la barra lateral de sesiones ahora se organizan en carpetas encima de las sesiones recientes, mostrando sus conversaciones más recientes y un botón para iniciar una tarea en ese proyecto. Las categorías y carpetas se pueden reordenar arrastrándolas, y los menús contextuales con clic derecho permiten abrir, renombrar, marcar como favorito, archivar, eliminar o heredar sesiones.

- Vuelve la compatibilidad de la aplicación de escritorio para Mac con procesador Intel (macOS x64) sin dependencias de ONNX. La memoria conserva la búsqueda léxica, mientras que la búsqueda semántica local y el razonamiento automático se omiten en hardware Intel.

- Guardar como ya no sobrescribe ni elimina el archivo de destino existente si la descarga falla. La eliminación de un dispositivo vinculado desde Configuración > Conexión se reintenta automáticamente al reconectar si el relé no estaba disponible temporalmente.

- La lectura y edición de archivos vinculan la reutilización de caché y los índices de rango a versiones de archivo exactas y verificadas. Al eliminar o aplicar parches a archivos grandes de más de 8 MiB en apply_patch, se limita el uso de memoria en lugar de leer archivos completos, y los permisos de vista previa de HTML local quedan estrictamente aislados en su sesión de origen.

- Los valores predeterminados de configuración se conservan en el código en lugar de archivos en disco: los archivos de configuración ahora solo almacenan tus cambios personalizados, permitiendo que los ajustes intactos adopten sin problemas los valores predeterminados actualizados en nuevas versiones.

- El consumo de recursos en segundo plano se reduce significativamente durante la inactividad, con menos revisiones del demonio, vigilancia de archivos suavizada en la búsqueda y resúmenes diarios en caché para las estadísticas de uso.

- Shift+Enter inserta de forma fiable un salto de línea en el editor de mensajes incluso después de caracteres con mayúscula, y presionar Enter ya no envía de forma prematura mientras se compone texto coreano en un IME.

- Revisión de calidad de traducción en los 11 idiomas compatibles, corrigiendo etiquetas de la interfaz y actualizando los cuadros de diálogo localizados.

## v1.0.12 - 2026-10-10

- El registro de cambios de Configuración > Acerca de muestra las notas de la versión instalada;
  en v1.0.11 aún terminaba en v1.0.10, tanto en la aplicación de escritorio como
  en la página web remota.

- El registro de cambios está disponible en todos los idiomas de la aplicación y, tras una
  actualización, la aplicación muestra una vez las novedades de esa versión.

- El Razonamiento automático está activado por defecto en los modelos compatibles: cada mensaje y
  cada paso de herramienta recibe el esfuerzo de razonamiento que necesita. Su modelo se descarga
  en segundo plano en el primer uso en lugar de al iniciar, y la tarjeta Integrado
  muestra el modelo y en qué se basa.

- Los enlaces a archivos en una conversación se abren a su lado, en el panel lateral, como pestañas. Un
  enlace nuevo reemplaza la pestaña de vista previa, así que los enlaces ya no acumulan pestañas; una pestaña
  se conserva cuando haces doble clic en ella, eliges Mantener abierto o editas el archivo. Como
  máximo se mantienen abiertas ocho pestañas de archivos. Configuración > General > Vista previa de enlaces lo
  desactiva.

- Los archivos CSV y TSV se abren como una tabla editable: copia y pega celdas, añade o
  elimina filas y columnas, guarda con Ctrl+S y deshaz o rehaz con Ctrl+Z
  y Ctrl+Y.

- Los archivos PDF y de Office (Word, PowerPoint, Excel) tienen vista previa en el panel lateral.
  Las páginas de Office se reabren al instante, y un enlace empieza a convertir su documento
  en cuanto lo señalas con el cursor.

- Las conversaciones se pueden marcar con estrella: los favoritos permanecen al principio de la lista
  de sesiones, y la estrella aparece al pasar el cursor sobre una fila.

- La búsqueda encuentra texto en conversaciones anteriores. Una conversación eliminada
  no deja resultados de búsqueda, sea cual sea la forma en que se eliminó.

- Al desplazarte hacia arriba mientras se transmite una respuesta, se mantiene tu posición en lugar de saltar
  de nuevo al final.

- Las acciones de GitHub de una respuesta se agrupan en una sola tarjeta de GitHub, y el bucle del
  indicador de razonamiento ya no da un salto al reiniciarse.

- Las cuentas de proveedor muestran el correo con el que iniciaron sesión, y volver a conectar la misma
  cuenta conserva su nombre y su historial de uso en lugar de añadir una entrada nueva.
  El diálogo de uso ya no lista las cuentas que se desconectaron.

- Un prompt devuelto de la cola al borrador ya no reaparece tras un reinicio, y
  reabrir la aplicación rápidamente mantiene la conversación editable en lugar de abrirla
  en solo lectura.

- Correcciones de traducción: etiquetas erróneas como Git en italiano, Models en
  vietnamita y Effort en chino y japonés ahora se leen correctamente.

- En la interfaz web del teléfono, Enter inserta un salto de línea y el botón de envío
  envía.

- Memoria se inicia en perfiles de Windows cuyo nombre de carpeta de usuario no es ASCII
  simple.

- Actualizaciones de seguridad de las dependencias image-size y js-yaml
  (CVE-2025-71329, CVE-2026-84375).

## v1.0.11 - 2026-10-08

- El navegador integrado vuelve a mostrar páginas en pantallas de Windows con escala superior
  al 100 %, en lugar de fallar con "Browser display did not recover after the
  page changed" (#8). Las páginas también siguen los cambios de escala de la pantalla, incluidas
  las pestañas que no estaban a la vista en ese momento.

- Los archivos de Word, PowerPoint y Excel (.docx, .pptx, .xlsx, .xlsm) se pueden
  adjuntar a mensajes y automatizaciones, y su texto llega a todos los modelos.
  Los tipos de archivo que no se pueden adjuntar ahora lo indican e insertan en su lugar
  la ruta del archivo, y los archivos vacíos o que no son PDF reales se rechazan con
  un mensaje claro.

- Los PDF y las imágenes de fases anteriores de una conversación se siguen enviando al modelo
  después de reiniciar la aplicación. Los modelos sin compatibilidad nativa con PDF reciben el
  texto del PDF. Al leer un PDF de más de 100 páginas se devuelven sus primeras páginas como texto,
  y los PDF protegidos con contraseña o no válidos devuelven un error claro en lugar de
  romper las solicitudes posteriores.

- Las imágenes y los archivos devueltos por herramientas MCP llegan al modelo como imágenes y archivos
  en lugar de texto codificado sin procesar; los medios no admitidos o demasiado grandes se describen.

- Los resúmenes que se generan al compactar una conversación larga ahora incluyen los mensajes
  largos e indican las imágenes y los archivos adjuntos.

- Los modelos locales de solo texto conservan el texto de los documentos adjuntos, y las imágenes
  anteriores se convierten en una nota breve en lugar de detener la conversación.

- Los comentarios, con capturas de pantalla opcionales, se pueden enviar desde Configuración > Acerca de,
  y allí también se puede leer el registro de cambios.

- Los mensajes recientes de la conversación se pueden encontrar por significado en la recuperación
  de memoria justo después de guardarse.

- Los resultados de búsqueda solo se reutilizan mientras siguen siendo recientes (#7), y una
  búsqueda de listas de archivos después de una búsqueda de contenido devuelve nombres de archivo en lugar del
  contenido anterior (#9).

## v1.0.10 - 2026-10-08

- Los proveedores de API personalizados se pueden registrar en Configuración con adaptadores de
  conexión específicos de cada proveedor.

- Los códigos QR de conexión remota aparecen solo cuando el relé está listo, y las tarjetas
  de vinculación obsoletas se eliminan.

- Los alias de modelos de OpenRouter que se actualizan automáticamente se pueden seleccionar y guardar para Principal y
  los agentes. Los alias más recientes y los modelos estables ya no se ocultan por error
  por la antigüedad del catálogo, las vistas previas más nuevas ni los límites de familia del selector de modelos.

- La inicialización del parche nativo mantiene activo su proceso mientras la verificación está
  pendiente, lo que evita una salida anticipada cuando el precalentamiento y la verificación se solapan.

## v1.0.9 - 2026-10-07

- Las instrucciones comunes y del proyecto llegan a cada conversación nueva incluso cuando
  la extensión Memoria no está instalada o está desactivada; ese interruptor ahora
  solo afecta a las herramientas de memoria y recuperación. Guardar una instrucción ya no
  espera varios segundos al modelo de embeddings, las instrucciones se incorporan tal
  como están escritas, sin identificadores internos, y pueden sumar hasta 32 KB.

- Iniciar sesión en GitHub desde Configuración, y cualquier otra función que inicie un
  proceso de terminal, vuelve a funcionar en la aplicación de escritorio instalada en lugar de
  fallar con "posix_spawnp failed". Una cuenta extra de GitHub obsoleta guardada por
  gh ya no hace que un inicio de sesión correcto informe "no account is signed in".

- Browser Use y Computer Use ya no piden aprobación antes de su primera
  llamada en una sesión, y `setup set_first_use_approval` ha desaparecido.

- La tarjeta de aprobación de herramientas coincide con las tarjetas apiladas sobre la entrada: el
  icono de advertencia, el título y la herramienta comparten una línea, el motivo queda debajo con
  solo el comando, la ruta o la URL que se aprueba (sin fila de carpeta ni volcado de
  argumentos), y Denegar queda discretamente junto a Permitir.

- Los modelos nuevos obtienen sus capacidades de los catálogos de los proveedores en lugar de
  esperar a una versión: cambios de esfuerzo a mitad de conversación en la ruta de ChatGPT,
  ajustes de Fast mode y de caché en la ruta de la API de OpenAI, Fast mode en
  Claude y esfuerzo de razonamiento en xAI. GPT-6.1 Sol y Claude Sonnet 5.5 quedan
  cubiertos ahora, y el interruptor Fast ya no aparece en los modelos de Claude que
  no pueden usarlo.

- Claude Sonnet 5.5 vuelve a mostrar sus notas entre llamadas a herramientas, y los modelos
  Claude Fable y Mythos pueden usar la búsqueda web alojada.

- La versión de cliente que espera cada proveedor se recuerda entre ejecuciones, de modo que
  un reinicio o un inicio sin conexión ya no recurre a un valor integrado antiguo.

- Más errores de "conversación demasiado larga" de GLM, Kimi, Qwen, MiniMax, xAI y
  otros backends ahora activan la compactación en lugar de terminar el turno, y una
  sobrecarga de Claude a mitad de respuesta sigue las mismas reglas de reintento y alternativa que una
  al inicio de la respuesta.

- Los avisos y errores ya no se apilan sobre la entrada: las confirmaciones de comandos de barra
  y los fallos de micrófono, adjuntos y comandos aparecen como
  notificaciones, y el progreso de la descarga de voz se muestra solo en su tarjeta de Configuración.
  Ahora todos los errores se leen igual, sin tarjeta con borde, y las descargas de
  modelos locales muestran una barra de progreso de ancho completo bajo su fila.

## v1.0.8 - 2026-10-05

- La aplicación para macOS está firmada con un certificado Developer ID y notarizada por
  Apple, de modo que una copia descargada se abre sin advertencia de Gatekeeper y la
  actualización automática de macOS puede instalar versiones nuevas. Los avisos de micrófono y AppleScript
  ahora explican para qué los usa Mixdog.

## v1.0.7 - 2026-10-04

- Browser Use en el teléfono transmite la página del escritorio en directo en lugar de
  actualizar instantáneas, y admite la misma entrada de ratón, táctil, rueda, teclado e
  IME que el panel de escritorio. Cuando un agente cede la página (por
  ejemplo, un CAPTCHA), el teléfono también la abre.

- La actividad de herramientas en la transcripción es más fácil de recorrer: cada fila empieza con un
  verbo breve, las lecturas y búsquedas muestran resultados por archivo, los listados muestran filas
  de archivos, los comandos van en su propio recuadro, la salida de `git diff` se muestra como diff,
  y una página visitada por el navegador obtiene una tarjeta que la reabre en el panel.

- Las notificaciones de turno terminado llegan antes, muestran texto sin formato en lugar de Markdown
  sin procesar, terminan en una frase completa y ya no se retrasan por
  tareas de shell en segundo plano de larga duración.

- Las sesiones usadas recientemente se abren más rápido tras un reinicio y al volver a visitarlas.

- La herramienta de configuración puede gestionar cuentas OAuth, opciones de desarrollador, anclajes del
  carril de actividad y el servidor MCP de un plugin, y se atienden las solicitudes de sesiones en
  paneles divididos. La ventana de borrado automático propia de un proveedor ahora prevalece sobre la global.

- La herramienta Git se activa dondequiera que `git` esté instalado, sin instalar una
  extensión. Las programaciones y los webhooks siempre se entregan a la sesión de la aplicación.

- La interfaz de la aplicación se mantiene al 100 % de escala, los ajustes guardados en otra ventana o
  terminal se aplican de inmediato, y los bordes, los iconos, el espaciado de las listas y las
  entradas de los diálogos son más coherentes.

## v1.0.6 - 2026-10-03

- Las notificaciones push del teléfono permanecen en silencio mientras la aplicación está en pantalla, siguen
  una suscripción que el navegador renueva por sí solo, y el interruptor se desactiva cuando
  las notificaciones están bloqueadas en los ajustes del sistema.

- La aplicación del teléfono ya no se queda en su pantalla de carga cuando vuelve tras
  una actualización del relé; termina de cargar en cuanto el escritorio se reconecta, y
  un primer inicio rápido ya no omite la instalación del service worker de la aplicación.

- En Android, el gesto de retroceso cierra el panel o menú abierto sin
  hacer parpadear la barra de navegación.

- Las pestañas del espacio de trabajo, el encabezado del panel lateral y el botón de limpieza de Studio son
  más compactos, y la pestaña seleccionada destaca con más claridad.

- Las etiquetas de uso son más cortas, la asignación hasta el reinicio se expresa por hora cuando
  queda menos de un día y nunca supera lo que queda, y las traducciones están
  pulidas en todos los idiomas.

## v1.0.5 - 2026-10-03

- La aplicación de escritorio puede mostrar una notificación del sistema, con sonido, cuando un turno
  termina con su respuesta final, y la notificación lleva de vuelta a esa
  sesión.

- Las herramientas de Office crean documentos docx, xlsx y pdf a partir de HTML mediante una
  sesión de navegador compartida.

- Uso muestra estimaciones del valor de la cuota y totales por sesión.

- Los hosts de Browser Use y Computer Use son más robustos: transformaciones de fotogramas, privacidad
  visual, capturas de pantalla en mosaico y recuperación tras fallos.

- La comprobación de sintaxis de PowerShell ya no confunde fragmentos de verbo y guion dentro de
  rutas con cmdlets.

- `adm-zip` se actualiza a 0.6.1 por CVE-2026-102282.

## v1.0.4 - 2026-10-01

- Los selectores de modelos se actualizan en cuanto cambia un proveedor. Los inicios de sesión OAuth
  basados en navegador (OpenAI, Grok, Cursor, Antigravity) y los cambios de cuenta ahora
  recargan el selector de inmediato en lugar de tras un reinicio, y un proveedor
  conectado, eliminado o cambiado en una ventana también actualiza todas las demás
  ventanas de escritorio y teléfonos vinculados.

- Cerrar la ventana ya no pregunta qué hacer. Configuración ofrece una opción "Al cerrar la ventana"
  entre ocultar en la bandeja (el valor predeterminado) y salir por completo,
  el icono de la bandeja está disponible desde el inicio, y el aviso de confirmación de salida
  dentro de la aplicación ha desaparecido.

- Las filas de agentes de los workflows se leen igual en todas partes: una fila sin modelo
  fijado, incluida Web Search, muestra "Predeterminado", y los nombres de los agentes y las etiquetas
  de modelo no se traducen. Las pestañas del espacio de trabajo no seleccionadas descansan sobre una placa tenue
  en lugar de divisores finos.

- La herramienta Goal y la habilidad goal-management describen los objetivos como una lista de tareas
  para trabajo aprobado que se prolonga a lo largo de varios turnos, y excluyen las programaciones recurrentes y
  los objetivos que esperan semanas por eventos externos.

## v1.0.3 - 2026-10-01

- La generación de medios registra una fila de uso por cada trabajo de imagen o video con los
  tokens, imágenes, segundos y costo que informó el proveedor, de modo que los medios de Gemini,
  Antigravity, Codex y xAI aparecen en los totales de uso y costo junto con los
  modelos de texto. Las tarifas de medios proceden del catálogo de precios publicado.

- Detener y Reanudar de Computer Use se recuperan limpiamente tras una limpieza fallida: los
  workers inactivos se retiran en lugar de agotar el tiempo de espera, y un Detener o Reanudar del usuario
  borra el estado obsoleto "input not confirmed released".

- Las sesiones que esperan tareas de shell en segundo plano se muestran como en espera en lugar de inactivas,
  y el indicador de tareas de shell ya no muestra las tareas de un propietario anterior ni pierde
  actualizaciones que llegan durante una consulta. Las listas de sesiones y agentes omiten redibujados
  redundantes cuando nada ha cambiado. El gráfico de uso, las páginas del carril, las pestañas del espacio de trabajo,
  las listas de extensiones y los diálogos tienen un estilo renovado.

- Los escaneos concurrentes idénticos de grep y read comparten un único escaneo nativo, los resultados
  en caché se invalidan por ruta tras las ediciones, y un parche cancelado se detiene
  antes de escribir más archivos. La búsqueda de code graph reconoce rutas de Windows
  sin importar mayúsculas, separadores, prefijos verbatim (`\\?\`) y UNC. Un
  hook previo a la herramienta que falla ahora bloquea la herramienta en lugar de dejarla ejecutarse.

- La habilidad del navegador mantiene las páginas en segundo plano salvo que la propia página
  sea el entregable o el usuario deba actuar sobre ella. El desarrollo de escritorio
  (`npm run dev`) y los scripts E2E directos de Windows se ejecutan en un perfil aislado nuevo
  en el puerto CDP `9342`.

## v1.0.2 - 2026-10-01

- Los botones de copiar de la transcripción pueden escribir en el portapapeles desde la
  ventana de escritorio de confianza. El texto de las respuestas, los bloques de código, la salida de herramientas y los diffs por archivo
  tienen cobertura de regresión para el texto copiado exacto, los reintentos y el contenido cambiante;
  las lecturas del portapapeles y los permisos para otras ventanas siguen bloqueados.

- Los comandos de modelo y esfuerzo abren el selector de modelos de la conversación actual, y
  los agentes desactivados conservan el modelo seleccionado para ellos. El tutorial inicial
  explica la recomendación del modelo Maintainer, y los diagnósticos ahora cubren
  proveedores locales, funciones integradas, voz y plugins ausentes o no válidos.

- Los enlaces de archivos de Windows manejan separadores codificados y rutas con espacios o
  texto coreano. Una mención de archivo cuya búsqueda inicial falló puede pulsarse
  para reintentar. Seleccionar todo de Studio incluye todos los elementos de la pestaña, no solo
  las páginas ya cargadas.

- Computer Use mantiene alineadas las referencias de captura con las relecturas de accesibilidad,
  revincula de forma segura los controles reconstruidos solo cuando su identidad observada coincide,
  y espera mientras el escritorio de entrada está bloqueado en lugar de tratar el bloqueo como
  un fallo del observador.

- Las pestañas del espacio de trabajo y el tutorial inicial tienen un estilo más claro, la barra lateral
  de sesiones empieza abierta, y los grupos de herramientas ya no muestran la insignia de fallo
  agregado. El texto de las instrucciones del proyecto ya no se añade al bloque de entorno
  del prompt del sistema. Los paquetes publicados excluyen las pruebas de desarrollo anidadas.

## v1.0.1 - 2026-09-30

- La aplicación de escritorio en Windows 11 ahora se asienta en un marco de ventana Mica con una interfaz más serena
  y monocromática: los menús emergentes y los paneles se separan con sombra en lugar de bordes,
  las selecciones ya no se vuelven azules y el acento se reserva para el estado en vivo. El texto
  sigue una única escala tipográfica (de pies de 12px a títulos de página de 20px y cifras
  destacadas), la pestaña seleccionada es una tarjeta elevada, los botones destructivos permanecen
  neutros hasta pasar el cursor, y los gráficos de uso y de contexto comparten una paleta.

- Al cerrar la ventana se pregunta una vez si mantener Mixdog en ejecución en la bandeja o
  salir por completo, y se recuerda la respuesta. Al salir mientras un agente sigue
  trabajando, se pregunta siempre.

- El uso de la suscripción muestra la parte de cada modelo como un área apilada bajo la
  línea del total, y su tarjeta emergente solo sigue al puntero dentro del gráfico.

- La conversación permanece anclada a su último mensaje cuando una tarjeta cambia de
  altura durante un desplazamiento. Los archivos SVG que escribe un agente aparecen como resultados de imagen
  y se abren en el visor del sistema, y los agentes entregan el trabajo visual, como
  SVG o páginas HTML, como archivos guardados en lugar de pegar su código fuente.

## v1.0.0 - 2026-09-30

- La memoria ya no puede quedar inutilizada por una reconstrucción del runtime. Un runtime de memoria
  reconstruido se publica con una nueva etiqueta de versión en lugar de reemplazar los archivos
  que las aplicaciones instaladas verifican, un runtime nuevo se instala junto al que está en uso
  en lugar de borrarlo mientras PostgreSQL aún se ejecuta desde él, y dos
  procesos que instalan a la vez ya no se borran mutuamente la descarga. Los despliegues
  de desarrollo local se niegan a ejecutarse desde una rama por detrás de su upstream.

- Las tarjetas de herramientas ya no marcan como fallidas las llamadas terminadas. Un comando cuya salida
  contiene una línea `status:`, un `git diff --quiet` o `git grep` que informa de una
  diferencia o de ninguna coincidencia, una consulta de code_graph que no encuentra el símbolo, y la paginación de
  resultados guardados de tidy ahora se muestran como completados; un comando git que termina con código distinto de cero
  se muestra como una salida, igual que el shell; y un comando de navegador o equipo detenido
  porque el usuario tomó el control se muestra como cancelado.

- Fallan menos llamadas a herramientas por un desliz de argumentos en el primer intento: la herramienta git añade un
  `git` inicial que falte, read declara en su esquema su límite de 10 destinos,
  y un Objetivo lleno de tareas completadas indica cómo hacer sitio para otras nuevas. Los registros
  de fallos ahora anotan los destinos de read y el tamaño total de los lotes de rutas.

- Las solicitudes se tarifican según el nivel con el que se enviaron realmente: las solicitudes Fast y
  Priority usan sus tarifas publicadas, una solicitud Fast reintentada como
  estándar se factura como estándar, y las variantes Fast de Cursor se facturan como su
  modelo de catálogo. Al activar o desactivar Fast, la línea de estado se actualiza de inmediato.

- Las reglas de validación de datos de Excel se comprueban antes de crear un libro, de modo que un
  tipo de regla desconocido o un límite ausente falla de entrada en ambos backends. El
  destello de actividad en vivo es una banda más corta y pálida, y los nombres de resumen de las herramientas usan el
  grosor medio.

## v0.9.175 - 2026-09-29

- Los agentes de Claude ahora mantienen su caché de conversación durante 5 minutos en lugar de
  una hora. Cuando la siguiente solicitud de un agente llega después de que esa caché haya caducado —
  tras una compilación o prueba larga, o cuando se retoma un agente terminado — este
  compacta primero su conversación, de modo que la solicitud reescribe la conversación compactada
  en lugar de todo lo que el agente había acumulado. En una reproducción del uso
  reciente de agentes de Claude, esto redujo el costo en tokens de los agentes en cerca de una cuarta parte. Las
  sesiones de Lead no cambian.

- Muchas sesiones en paralelo ya no se ralentizan entre sí. Los mensajes
  pendientes se guardan por sesión, los resúmenes de sesión y el uso del gateway se
  añaden en lugar de reescribirse, las transcripciones almacenadas se analizan fuera del bucle
  principal, y un ciclo de memoria que falla espera cada vez más en lugar de reintentar en un bucle
  cerrado. Cuando el daemon termina, registra el motivo. El host de sesiones
  multiproceso independiente ha desaparecido; las sesiones se ejecutan en el propio daemon.

- El uso de suscripción registrado antes de un cambio de cuenta ahora se cuenta para la
  cuenta que estaba en uso cuando empezó el registro. Grok, Claude y Cursor
  informan de sus versiones de cliente actuales en lugar de fijas.

- La aplicación de escritorio ya no muestra una sesión en blanco cuando el daemon entrega
  su contenido justo después de responder a la solicitud de apertura. El script de arranque de la aplicación empaquetada
  está permitido por la política de seguridad de contenido, y se han corregido las comprobaciones de raíz de proyecto,
  los errores de despacho del relé y la restauración de sesiones del navegador.

- Libros y documentos editados sin Office: borrar una celda vacía ya no
  elimina la celda siguiente, al eliminar un comentario se encuentran los comentarios con
  formato de autor, se resuelven las partes enlazadas por rutas absolutas, y el texto que
  parece un patrón de reemplazo se inserta literalmente.

- Los runtimes descargados (PostgreSQL, pgvector, fuentes, FFmpeg) se comprueban
  con sumas de verificación fijadas antes de usarse. Las herramientas nativas corrigen un análisis de id de ventana
  que podía partir un carácter multibyte, un cálculo de tiempo que podía
  desbordarse y un reemplazo de instantánea que podía dejar un archivo parcial.

## v0.9.174 - 2026-09-29

- El diálogo de uso ahora responde a una segunda pregunta: cómo se agotó la cuota de una suscripción.
  Junto al uso de tokens, una pestaña Uso de suscripción sigue las ventanas de límite propias de cada
  proveedor —Codex, Claude, Grok, Cursor, Antigravity y
  OpenCode Go— a medida que suben y se reinician, con los modelos que movieron el medidor
  y el historial de ventanas anteriores. Mixdog registra cada lectura de cuota que
  mide; una subida sin ninguna solicitud de Mixdog detrás se muestra como uso ajeno
  a Mixdog, por ejemplo la aplicación web del proveedor. Un medidor de proveedor en el
  panel de uso abre directamente su propia suscripción.

- `/doctor` también funciona en la aplicación de escritorio, como diálogo (también en Configuración →
  Sistema → Doctor). Ejecuta las mismas comprobaciones de estado de solo lectura que la TUI, todas
  a la vez y con un plazo por comprobación para que una comprobación bloqueada no pueda ocultar
  las demás, y cada advertencia o fallo indica cómo solucionarlo.

- Las presentaciones nuevas de PowerPoint se diseñan en HTML. El modelo maqueta cada diapositiva en
  HTML y CSS, un Chrome o Edge local la renderiza, y `author` convierte lo que dibujó el
  navegador en objetos nativos y editables de PowerPoint: cuadros de texto que conservan
  los saltos de línea del navegador, formas, líneas, tablas, gráficos e imágenes.
  El texto coreano se divide donde el lector lo espera, una comprobación de geometría rechaza las diapositivas
  cuyas alineaciones declaradas el navegador no puede confirmar, y `render` muestra
  cada página HTML junto a su renderizado de PowerPoint. La ruta por script se mantiene para
  presentaciones que quieran los dispositivos medidos del kit, o cuando no existe un navegador local.

- Insertar o eliminar filas y columnas en un libro sin Excel ahora
  reescribe todo lo que nombra esas celdas, igual que Excel: fórmulas de
  todas las hojas, nombres definidos y áreas de impresión, formatos condicionales,
  validaciones, series de gráficos, orígenes de tablas dinámicas, filtros, vínculos, combinaciones, tablas y
  dibujos. Antes las celdas se movían mientras sus referencias seguían igual, así que el total de un
  informe seguía sumando el rango antiguo y mostraba 72,200 donde Excel mostraba
  74,700. Una edición cuyas referencias no se pueden reescribir se rechaza, con la
  lista, antes de que cambie nada.

- Los PDF y las bandas de hoja de cálculo compuestas mantienen en una sola línea las fechas, horas, fracciones y
  cantidades coreanas. "10월 14일", "14시 30분", "3분의 1", "12만 6천 원" y
  "24억 원" ya no se parten por la mitad, lo que había dividido una fecha de decisión o
  un ahorro en dos líneas.

- Los archivos de Office salen igual tanto si los produjo Microsoft Office como el
  escritor portátil integrado. Una larga comparación lado a lado de ambos
  alineó el espaciado, el modo de compatibilidad y las tablas de Word; el autoajuste, las sangrías,
  los bordes, la configuración de impresión y los gráficos predefinidos de Excel; el ajuste de texto coreano,
  las fuentes de Asia oriental, los pies, los recortes de portada, las sombras y la transparencia de PowerPoint; y
  la alineación y los anchos de tabla de PDF. Las comprobaciones de revisión informan de los mismos problemas en ambos
  backends, los gráficos de Excel pueden leer el rango de otra hoja, y `set_chart_data`
  conserva los vínculos y los nombres de serie de un gráfico.

- Computer Use funciona en macOS y Linux. Las compilaciones de escritorio para esos sistemas
  incluyen un backend nativo que habla el protocolo del host de Windows y aplica
  las mismas listas de acciones y límites. Una secuencia ahora también puede actuar sobre varios
  elementos de una observación: cada paso posterior vuelve a demostrar su elemento frente
  al árbol de accesibilidad en vivo, y la cadena se detiene ante un cambio de ventana, un
  fallo, o un elemento desactivado o fuera de pantalla.

- La aplicación del teléfono se abre y reconecta más rápido y mueve muchos menos datos. La
  transcripción se muestra justo después de la primera sincronización, las reconexiones cortas se reanudan
  como deltas en lugar de una resincronización completa, el teléfono refleja solo la pestaña que muestra,
  la revisión de turno contraída lee nombres de archivo y recuentos sin texto de parche,
  y las búsquedas lentas en proyectos ya no retrasan otras llamadas. Una aplicación de teléfono mantenida
  abierta comprueba si hay un despliegue nuevo al volver al primer plano, y
  adopta uno fuera de pantalla incluso a mitad de turno.

- El daemon usa menos memoria y se bloquea menos: las sesiones guardan solo lo que
  cambió, el registro de uso trabaja fuera del hilo principal, los bloqueos de archivos y las llamadas a
  git ya no lo bloquean, y las transcripciones largas se paginan en pasos de 1 MB. El escritorio
  y el teléfono renderizan Markdown en streaming y el desplazamiento táctil con menos maquetaciones,
  y la transcripción de la aplicación web ya no tiembla mientras se miden las filas.

- La entrada de voz indica que se está preparando hasta que la captura realmente empieza,
  precalienta la transcripción mientras se habla, y transcribe más rápido sin bloquear
  la aplicación.

- Los resultados de herramientas cuestan menos tokens al modelo. `read` devuelve sus filas sin
  números de línea —la TUI y el escritorio siguen dibujando la columna— con cerca de un 16 %
  menos de tokens en sesiones grabadas; los avisos de shell y de tareas son más cortos; y
  las ediciones informan de rutas relativas al directorio de trabajo.

- La compactación arrastra menos material obsoleto en ventanas de contexto grandes. La
  conversación literal y el historial reciente de herramientas conservados en una Compactación están
  limitados a 20,000 tokens en lugar de crecer con la ventana. Una instantánea de navegador o
  una observación de escritorio que otra posterior de la misma página o ventana
  reemplazó conserva solo su resultado y un puntero al original archivado,
  y las respuestas más antiguas descartan su reproducción opaca del proveedor mientras conservan sus llamadas a
  herramientas y resultados.

- Un proveedor que no está disponible brevemente ya no termina el turno en cuanto
  se agotan sus propios reintentos. Mientras nada haya llegado a la pantalla, el turno
  espera durante unos cuantos ciclos de recuperación más, de 15 segundos hasta un minuto,
  y respeta el Retry-After del propio servidor. Cuando un stream se corta mientras los argumentos de una llamada a
  herramienta aún están llegando, esa llamada no se ejecuta, y se indica al modelo
  que divida el contenido en llamadas más pequeñas en lugar de reenviarlo
  completo.

- OAuth de Cursor y de Antigravity (Gemini) son interruptores independientes en Configuración →
  Desarrollador, y cada uno se activa solo después de confirmar el riesgo de restricciones de cuenta
  que conlleva usar ese proveedor mediante OAuth. La variable de entorno
  `MIXDOG_DEV_PROVIDERS` ya no los activa.

- La conversación ya no salta cuando las barras sobre el compositor se abren o
  cierran: se deslizan sobre el movimiento en lugar de desplazar la transcripción
  toda su altura de golpe, y al abrir una sesión ya no parpadea un recuento de revisión de turno
  que desaparece un momento después.

- Al renombrar un archivo o carpeta en el explorador, sus pestañas de editor abiertas pasan a la
  nueva ruta. Un archivo con ediciones sin guardar se rechaza hasta que se guarde, ya que su
  búfer pertenece a la ruta antigua.

- Studio limpia en bloque: los elementos seleccionados, todo lo anterior a una fecha,
  entradas cuyos archivos ya no existen, o todo de un mismo tipo. Configuración → Acerca de muestra una
  dirección de soporte con botones Copiar y Email, y el diálogo Clear browsing data
  del navegador integrado se ha eliminado.

- Un turno de objetivo automático que no llama a ninguna herramienta ahora espera en lugar de volver
  a solicitar.

## v0.9.173 - 2026-09-22

- Un mensaje en cola restaurado conserva el texto que confirmó el daemon. Al restaurar uno
  se publica dos veces en el mismo instante —primero la suposición local, la
  respuesta del daemon un momento después— y ambas se marcaban con el reloj. Cuando
  coincidían en el mismo milisegundo, el prompt trataba la segunda como la primera y
  conservaba la suposición, de modo que un mensaje editado podía volver sutilmente incorrecto. El prompt
  ahora sigue el propio texto, no solo la marca de tiempo.

- Saltar dos veces en un mismo instante ya no pierde el segundo salto. Dos solicitudes de "ir a esta
  línea" dentro del mismo milisegundo llevaban la misma marca, y el
  editor leía solo la marca, así que la segunda se descartaba y el cursor se quedaba
  en la primera línea.

- Una búsqueda que se bloquea ya no arrastra consigo a todo el motor de búsqueda. El
  motor ya sabía responder a una solicitud errónea con un error y seguir
  funcionando, pero la compilación distribuida estaba hecha de modo que cualquier fallo mataba el
  proceso —perdiendo todas las demás búsquedas en curso y el índice de archivos
  en caliente. Ahora sobrevive, responde a esa solicitud con un error y conserva
  sus cachés. Si un fallo ocurre mientras se recopilan archivos, las
  rutas ya recopiladas se publican igualmente en lugar de desaparecer en silencio de
  la respuesta.

- Aplicar y Eliminar en una fila de proveedor local quedan en la misma línea. Se diferenciaban
  en dos píxeles porque la fila mezclaba un campo de entrada más alto con un botón más bajo.

- La limpieza de código te avisa cuando una herramienta no es la que crees. Si un
  formateador o linter con el mismo nombre es accesible en tu equipo pero no
  es el que ejecuta Mixdog, el informe ahora nombra ambos, con sus versiones:
  ejecutar ese otro binario no dice nada sobre el resultado que se te mostró. Una ejecución de limpieza
  también separa los hallazgos en archivos que ya has tocado de los hallazgos en
  archivos sin tocar del repositorio, de modo que aplicar correcciones a un directorio entero
  ya no reescribe archivos que nunca quisiste cambiar.

- Actualizar tu aplicación instalada ya no se detiene porque tu antivirus eliminó un
  archivo que la actualización descarta de todos modos. La preparación desempaquetaba toda la aplicación instalada y
  borraba la parte que iba a reemplazar; un solo recurso del renderer en cuarentena
  bastaba para abortar el despliegue.

## v0.9.172 - 2026-09-21

- Una página ya no se abre anunciando descargas que nunca hizo. Los archivos guardados
  pertenecen a la sesión, pero cada página rastreaba lo que había informado empezando
  desde cero, así que cada página abierta después recibía al llamante con todo el
  atraso —una página de búsqueda informando de un archivo que otra pestaña había guardado minutos
  antes. Una página nueva empieza ya al tanto de lo ocurrido antes de que existiera;
  un archivo guardado mientras está abierta sigue llegándole.

- Los fallos propios del navegador ya no se leen como fallos de la página. Una llamada CDP agotada,
  un marco hijo que no se pudo adjuntar, una interceptación que no se pudo
  responder: todos se registraban como errores de consola de la página, así que una respuesta sobre un
  sitio sano podía empezar con `CDP Runtime.evaluate timed out` como si el sitio
  lo hubiera registrado. Siguen siendo legibles mediante `console`, marcados con `[browser]`, y
  ya no cuentan entre los errores de los que una página es responsable.

- Un plazo agotado tras un diálogo abierto lo indica. Un alert, confirm o prompt
  congela el hilo principal de la página, así que la siguiente llamada moría por tiempo de espera sin
  más que el plazo —y el reintento evidente agotaba el tiempo igual. El
  error ahora nombra el diálogo y su texto, e indica que hay que responderlo con
  `handle_dialog` antes de volver a actuar sobre la página.

- Un cambio de ruta del lado del cliente se responde con la pantalla que produjo, no con la
  que el llamante dejó. Las aplicaciones de una sola página mueven la dirección con `history.pushState`
  y renderizan la vista nueva un momento después; no se carga ningún documento, así que la espera vio una
  página quieta y volvió de inmediato —y un `expect.url` se cumplía con la nueva
  dirección antes de que se dibujara nada. Hacer clic en "Learn" en react.dev respondía con
  la página de inicio bajo la dirección `/learn`. Cuando una acción cambia la dirección
  sin una carga, la respuesta ahora espera a que la página se quede quieta y una condición de
  URL no puede acortarlo. Medido en el arnés con dispositivos reales:
  las latencias de navigate, click y snapshot no cambian, porque solo los cambios de ruta dentro del mismo
  documento tienen la espera adicional.

- El detalle de un WebSocket muestra la solicitud de actualización que realmente envió. Solo se
  registraban la dirección y la respuesta del handshake, así que `network` respondía con
  una sección de cabeceras de solicitud vacía —y una actualización rechazada suele explicarse
  por `Origin`, `Sec-WebSocket-Protocol` o una cookie. Las credenciales siguen ocultas.

- Un clic que abre una pestaña ya no se informa como un clic que no hizo nada.
  Un enlace `target="_blank"` deja intacto el documento actual, así que la respuesta
  decía "No observable change" e indicaba al llamante que buscara un elemento que lo cubriera,
  mientras la página que acababa de abrir estaba en `list_tabs` sin mencionarse.
  La respuesta ahora nombra la página que se abrió y cómo actuar sobre ella.

- `drag` admite destinos sin instantánea como cualquier otra acción de puntero. Sus dos
  extremos solo aceptaban refs o coordenadas sin procesar, y los elementos que una página hace
  arrastrables —tarjetas, filas de lista, zonas de soltado— a menudo no tienen nombre accesible y
  por tanto ningún ref, así que moverlos significaba fundamentar primero una instantánea visual incluso
  cuando se conocía el selector CSS. `target` y `dropTarget` ahora nombran los dos
  extremos, resueltos juntos en una observación; las refs y coordenadas funcionan
  como antes, y ambos extremos siguen debiendo direccionarse de la misma manera.

- Un archivo guardado ya no se anuncia como una solicitud fallida. Una dirección que
  se convierte en descarga cancela su propia navegación, y Chromium informa de esa
  cancelación como `net::ERR_ABORTED`, así que una respuesta que listaba la descarga
  también la listaba como un fallo de red reciente. Las solicitudes canceladas —descargas, fetches
  que la página abandonó, navegaciones reemplazadas por otra— siguen siendo legibles mediante
  `network` pero ya no se señalan por iniciativa propia como fallos de la página; una solicitud que
  falló de verdad sí se sigue señalando.

- Una respuesta `brief` ya no convierte un campo rellenado en un cambio de toda la página.
  Compara con la observación previa del llamante, y cuando esa observación
  estaba limitada o filtrada nunca había informado del resto de la página, así que cada
  elemento fuera de ella se listaba como "changed or new". Rellenar tres cuadros de un
  formulario respondía con quince elementos, y escribir una palabra de búsqueda respondía con
  ciento cuarenta y seis. La respuesta ahora separa lo que la acción cambió de forma demostrable
  de lo que la observación anterior simplemente nunca cubrió, e indica
  cuánto de la página contenía esa observación. En ambos casos no se omite nada.

- Las cabeceras de solicitud en `network` son las que realmente se enviaron. Chromium
  informa primero de un conjunto provisional y añade después idioma, codificación, client hints y
  cookies, así que el detalle de una solicitud podía mostrar dos cabeceras y dar a entender
  que la página nunca pidió contenido en coreano. Ahora se fusiona el conjunto posterior;
  las credenciales se siguen nombrando y nunca se muestran. Los nombres de cabecera no distinguen mayúsculas
  y los dos informes los escriben distinto, así que la fusión conserva una entrada por
  cabecera —la grafía y el valor que fueron por la red— en lugar de listar
  `User-Agent` y `user-agent` como si la solicitud llevara ambos.

- Los sitios ven Browser Use como la compilación de Chrome que los renderiza. La cadena de agente
  aún llevaba la versión de la aplicación de escritorio y el runtime de Electron, mientras que los
  client hints que recibían las mismas páginas nombraban solo Chromium; GitHub respondió a
  esa contradicción con un muro de inicio de sesión en un repositorio público. La partición
  del navegador ahora presenta la cadena de Chrome simple —una huella menos y
  menos rodeos por "navegador no compatible"— y un agente de usuario emulado sigue prevaleciendo
  cuando una tarea pide uno.

- Las páginas que siguen adjuntando marcos se pueden observar de nuevo. Los portales y las portadas
  de noticias abren espacios publicitarios y widgets en ráfagas, y una instantánea que empezaba
  a mitad de una ráfaga solía rendirse con "frame topology changed during observation"
  —de forma reproducible, en el primer y el segundo intento. Las observaciones no tienen efectos secundarios,
  así que el recolector ahora espera brevemente a que la ráfaga se asiente y vuelve a leer,
  hasta un pequeño límite, en lugar de entregar al llamante un error por una página que
  simplemente estaba ocupada. Cuando una lectura sigue fallando, la respuesta ahora indica que la página
  está cargada y solo falló su lectura, de modo que el siguiente paso es observar
  de nuevo en lugar de abandonar una página que está bien.

- Una página informa solo de sus propios fallos. Las solicitudes y los errores de consola del
  documento anterior permanecían en los registros, así que una instantánea de una página sana podía
  listar solicitudes abortadas del sitio visitado antes, y `console` en una
  página limpia podía responder con los errores de la página anterior; ambos enviaban al
  lector tras un fallo que no existía. Cargar un documento nuevo los borra;
  navegar dentro del mismo documento los conserva, porque nada se recargó.

- Las carreras de pantalla de Browser Use ya no son fallos. Una captura que pierde frente a una
  navegación o un cambio de tamaño de ventana ahora responde con un marcador de remuestreo en lugar de
  un error, porque el panel siempre iba a pedir de nuevo lo que
  mostrara la página a continuación. La navegación normal solía llenar el registro de la aplicación con fallos
  de captura —diecisiete en una ejecución del arnés, ninguno ahora— y un teléfono vinculado
  informaba de la misma carrera como "could not connect to browser screen"; ahora
  vuelve a muestrear a la cadencia activa e informa solo de una pantalla que realmente
  deja de avanzar.

- Borrar los datos de navegación de Browser Use. El panel del navegador tiene un botón de borrador que
  elimina la caché, los datos que los sitios guardaron en este dispositivo y las cookies, cada uno
  como decisión propia: la caché viene preseleccionada porque perderla cuesta una
  recarga más lenta, mientras que las cookies cierran la sesión en todos los sitios y nunca son el valor predeterminado.
  Cada ámbito se borra por separado, de modo que un fallo se informa como fallo
  en lugar de desaparecer tras los ámbitos que funcionaron. Borrar las cookies también
  reescribe el archivo sellado que conserva los inicios de sesión entre reinicios, de modo que un
  inicio de sesión borrado no vuelve la próxima vez que se abra la aplicación —y si
  ese archivo no se puede reescribir, las cookies se informan como no borradas en lugar de
  como hechas. Hasta ahora la partición compartida crecía en disco sin forma de
  recuperar el espacio.

- Las métricas de `performance` de Browser Use informan de la memoria del proceso que pinta
  la página, no solo del heap de JavaScript: una página cuyas imágenes y capas retienen
  la memoria solía parecer pequeña. La lectura nombra el proceso, ya que un mismo
  renderer puede pintar varias páginas del mismo sitio.

- La política de dominios de Browser Use cubre las conexiones entre pares. Cuando un operador
  restringe los dominios a los que una página puede llegar, WebRTC ya no sortea el
  filtro mediante STUN y TURN: las conexiones entre pares se rechazan en la página y
  en cada marco hijo. Sin política de dominios no cambia nada, y esto
  sigue siendo contención para el código de la página, no un límite de red.

- Capturas de elementos de Browser Use. `snapshot mode=visual` acepta `ref` o
  `target` y devuelve ese elemento como imagen propia. El recuadro se mide en
  píxeles CSS del documento superior —los marcos del mismo proceso suman su desplazamiento en
  el lado de la página, un marco de origen cruzado suma el desplazamiento de su sesión sin la prueba
  de impacto que protege la entrada, porque una imagen no despacha nada y un marco
  bajo una transformación CSS merece una igualmente— y el recorte se escala por la
  relación entre imagen y viewport, de modo que funciona
  en una pantalla ampliada o de alta densidad. Un elemento más alto o ancho
  que la ventana se recorta de la captura del documento en lugar del viewport, de modo que una tabla
  o artículo largo llega entero en lugar de terminar en el pliegue; solo una página demasiado
  grande para capturarse recurre a la parte visible, e informa de ello. La imagen es
  solo de inspección: nunca se vincula como anclaje de coordenadas, porque la ref
  sigue siendo la forma de actuar sobre el elemento. `mode=semantic`, `fullPage` y
  `format=pdf` rechazan un destino en lugar de ignorarlo.

- Fidelidad de entrada de Browser Use. `drag` ahora completa el arrastre HTML5 propio de una página:
  la interceptación de arrastre de Chromium entrega la carga que la página inició y
  el gesto termina como `dragEnter`/`dragOver`/`drop`, que es lo que realmente escucha
  una tarjeta kanban, una lista ordenable o una zona de soltado de archivos;
  las páginas que solo siguen eventos de ratón mantienen la ruta anterior. `type` envía un
  evento de tecla real por carácter en lugar de insertar toda la cadena, de modo que
  el autocompletado y los cuadros combinados guiados por pulsaciones reaccionan, mientras que los caracteres
  fuera del teclado de EE. UU. (coreano, emoji) se siguen insertando como texto. `press`
  envía los códigos de tecla de EE. UU. para la puntuación (`.` era Delete, `-` era Insert),
  evita que un atajo escriba un carácter y ya no deduce Shift de una
  letra mayúscula, lo que había convertido `Control+A` en `Control+Shift+A`.
  `upload` suelta archivos sobre un elemento que nunca abre un selector de archivos, con una
  protección que neutraliza un soltado sin gestionar —de lo contrario el navegador lleva
  la página al archivo soltado— e informa claramente cuando nada lo aceptó.

- Fidelidad de observación de Browser Use. `scroll text=` busca en marcos y shadow
  roots como hacen `read` y `expect`, elige una coincidencia entre todos ellos y ya no
  se desplaza a un elemento contraído. `expect.text` normaliza los espacios
  dentro de una línea pero conserva los saltos de línea, de modo que el marcado con sangría coincide mientras que dos
  bloques separados nunca se funden en una sola frase. Los diagnósticos de consola conservan
  lo que registró una página: los argumentos de objeto llegan como una vista previa legible en lugar
  de un mensaje vacío, las entradas nombran el script y la línea que un lector
  abriría, y un `throw` simple no capturado lleva su ubicación. Las instantáneas marcan
  `aria-hidden`, un `select` nativo fallido lista las opciones que sí encontró,
  y `aria-labelledby` se resuelve dentro de un shadow root.

- Browser Use cuenta los diagnósticos que no pudo incluir. Un informe de página muestra los
  tres errores de consola y fallos de red más recientes, que se leían como toda la
  historia: doce fallos llegaban como tres. El informe ahora indica el total y
  remite a `console` o `network` siempre que la lista está limitada.

- Browser Use admite cuándo un extracto de página se detiene antes. El texto visible de una
  instantánea está limitado, y el informe decía solo "condensed", así que un artículo largo
  se leía como si el extracto fuera toda la página. Ambas rutas de instantánea —la
  captura de accesibilidad y la alternativa DOM— ahora marcan un extracto recortado, y
  el informe indica cuánto contiene y dice que la página tiene más.

- Los adjuntos informan del tamaño de la imagen que realmente produjeron. Ajustar una
  imagen a un presupuesto de parches de visión recorta los bordes de uno en uno, lo que puede pedir
  un recuadro que la imagen no llena; la versión resultante salía más pequeña
  que el tamaño informado a su lado, y las coordenadas mapeadas con ese tamaño
  salían desviadas. El redimensionado ahora informa de las dimensiones de la imagen producida.

- Browser Use indica dónde falló un script de la página. `evaluate` conservaba solo la primera
  línea del error del navegador, así que un script de varias líneas informaba
  `TypeError: ...` sin nada para localizarlo. El fallo ahora lleva consigo el marco de
  pila más interno, y el arnés de integración fija la posición
  que informa un throw en una línea posterior.

- Browser Use nombra un PDF en lugar de informar de una página vacía. Abrir un enlace
  a un PDF confirmaba la dirección, pero el guest no tiene visor para él, así que la
  instantánea mostraba una página sin título ni texto y ruido de consola sobre una hoja de estilos
  de visor bloqueada: nada que dijera qué había pasado. El informe de la página
  ahora indica que el documento es un PDF que este navegador no puede mostrar y que
  el archivo hay que leerlo desde su URL, y los fallos que los componentes
  incluidos de Chromium generan para sus recursos `chrome-extension://` ya no
  aparecen como errores de consola o de red de la página. El arnés de integración
  cubre la navegación, el informe silencioso y una instantánea posterior de la página.

- Browser Use deja de rebotar `close_tab` sobre la pestaña visible. `list_tabs`
  imprime la página visible con un id de página normal, así que apuntar `close_tab` a
  ella se respondía con `unknown background tab "p12"; call list_tabs` —el
  listado que había dado el id. El rechazo ahora indica que la página pertenece al
  panel del navegador y sugiere navegarla a otro sitio o usar `hide`, y los nombres
  no relacionados siguen informando de una pestaña en segundo plano desconocida.

- Browser Use indica lo que realmente hizo una confirmación de salida. Una página que protege
  trabajo sin guardar detenía una navegación con un diálogo `beforeunload`, y la
  respuesta pedía `handle_dialog`, pero Chromium responde a esa confirmación
  por sí mismo, así que la llamada siempre volvía con "no JavaScript dialog is currently
  open" mientras repetir la navegación repetía la misma instrucción. La
  respuesta ahora indica que la navegación se abandonó y la página se quedó,
  que no queda nada por responder, y que el trabajo que contiene la página
  hay que terminarlo o descartarlo primero; el arnés de integración cubre toda la
  secuencia, incluida la navegación que se completa una vez desaparece la protección.

- La emulación de configuración regional de Browser Use llega al servidor. `emulate locale` fijaba
  solo `navigator.language`, así que la página seguía pidiendo el idioma antiguo
  y los sitios negociaban contenido que contradecía la emulación; ahora lleva la
  configuración regional también como `Accept-Language`, y al borrarla se restablece la negociación
  propia del navegador.

## v0.9.171 - 2026-09-18

- Recuperación de versión: el artefacto del relé de producción preparado se identifica solo por
  la ejecución (`production-relay-<run_id>`) y se sube con `overwrite: true`. El
  nombre incluía el intento de ejecución, pero una reejecución parcial conserva el trabajo correcto
  `stage-production-web-relay` mientras reejecuta
  `deploy-production-web-relay` como dependiente del trabajo fallido, así que el
  artefacto con alcance de intento nunca existió y el despliegue moría con "Artifact not
  found" antes de poder llegar a producción. Así es exactamente como v0.9.170
  publicó su versión de GitHub y su paquete npm sin desplegar el relé
  web. `overwrite: true` evita que una reejecución completa, en la que el trabajo de preparación
  sí se ejecuta de nuevo, choque con el artefacto del intento anterior, y la
  puerta de publicación comprueba tanto el nombre como el overwrite.

## v0.9.170 - 2026-09-17

- Consolidación del prompt del sistema. Cada regla ahora tiene un único responsable: la capa
  compartida (`rules/shared/*.md`) es solo política de herramientas y abre con
  `# Tool Calls` (primero el batching; `05-parallel-calls.md`), el rol Lead es
  un solo archivo (`rules/lead/LEAD.md`: comunicación con el usuario, briefing de agentes y
  notificaciones de finalización tras `<!-- tools: agent -->`, tono), y el
  contrato común de agentes es un solo archivo (`rules/agent/AGENT.md`: cadena de
  mando, sin autoverificación, inglés, forma del handoff). `00-general.md`,
  `02-persona.md`, `lead-brief.md`, `00-core.md`, `00-common.md` y
  `75-goal.md` han desaparecido: las frases que sobreviven pasaron al archivo que
  las posee, y las frases que ya declara la descripción de una herramienta (`load_tool`,
  `Skill`, `goal`, aprobación de `memory`, `task wait`, el esquema de `code_graph`,
  la forma de las llamadas a read, el enrutamiento de Git, el enrutamiento de browser/computer) se declaran
  solo allí. La precedencia es por rol: la última solicitud explícita del usuario para Lead,
  el último brief de Lead para los agentes. La regla de preámbulo de Lead ahora lleva
  su motivo (el usuario solo ve tu texto) y pide una línea, no un recuento de
  palabras; la regla de briefing dice que un agente nunca ve la conversación, que
  los hallazgos se sintetizan en rutas, líneas y el cambio exacto ("based
  on your findings" nunca), y que el resultado de un agente nunca se predice.
  Las reglas de acciones destructivas que estaban repartidas en cuatro secciones están en una sola
  sección `# Destructive Actions`. Los archivos de rol (`agents/*/AGENT.md`) eliminan las
  frases de bloqueo/handoff que posee el contrato; `maintainer` gana frontmatter de nombre y
  descripción. Estilos de salida: el encabezado `## Depth` sustituye a
  `## Depth Variation`, y la redacción de los informes de progreso vive solo en las reglas de Lead.
  El workflow Default ya no lleva el párrafo de reviewer-fallback;
  va con el bloque de modo de orquestación que inyectan los modos
  que delegan. Descripciones de herramientas: `edit` ya no apunta a `apply_patch`
  en superficies que lo filtraron, `shell` dice que Git va a `git` solo cuando
  esa herramienta está presente, `read`/`grep` eliminan los límites de bytes que el runtime informa
  de todos modos, `code_graph` indica que `symbols` es el esquema. Los proveedores que
  entregan ellos mismos el recordatorio de ronda (`anthropic-oauth` como mensaje de sistema con alcance de turno,
  `cursor` mediante su relé) declaran `deliversRoundReminder`
  para que el canal del runtime permanezca en silencio: las sesiones de Cursor ya no reciben el
  recordatorio de batching dos veces por ronda. La comprobación de procedencia del aviso de batching
  normaliza los separadores de ruta y acepta un directorio mostrado como prefijo de una
  ruta más profunda en el resultado anterior, de modo que una llamada de seguimiento sobre una ruta que el último
  resultado reveló ya no se lee como una única llamada no relacionada (dos
  falsos positivos por sesión antes). El esquema de ruta de `setup` declara
  `contextPercent` como entero acotado (el ejecutor sigue exigiendo un
  múltiplo de 10) para que Gemini deje de recibir un marcador de enum
  irrepresentable. Las expectativas de pruebas obsoletas que dejó el commit de batching
  se actualizan, y dos pruebas dependientes de tiempo/entorno se hacen
  deterministas. La habilidad de proyecto `gamerscroll-article` queda limitada
  a su proyecto.
- Las versiones de GitHub ahora llevan la sección de CHANGELOG.md de la versión como sus
  notas, seguida del enlace de comparación; el borrador antes dependía de
  las notas generadas por GitHub, que solo listan PR fusionados y dejaban la página
  con un enlace `Full Changelog` desnudo porque Deploy hace commit directamente a main.
- Batching de herramientas: tras tres rondas seguidas de una sola llamada de una misma herramienta cuyas
  llamadas no se necesitaban entre sí (sin argumento tomado del resultado anterior,
  sin paso ordenado tras una mutación; una herramienta distinta reinicia la racha, así que
  read → shell → apply_patch nunca se informa; las esperas de tareas, Computer Use,
  los pasos de navegador y las cargas de esquemas/habilidades nunca cuentan), o una
  ronda de llamadas de la misma herramienta que difieren solo en un campo de array, el runtime añade un
  breve `<system-reminder>` que nombra los argumentos de array de la superficie de herramientas
  de la sesión; se repite cada vez que el patrón reaparece y solo una ronda en batch
  lo borra (registrado como `batching_nudge`). Un `read` de un solo archivo justo después de
  una ronda de grep/code_graph/glob/find que localizó varios archivos recibe de vuelta el
  conjunto localizado con la forma que admite una llamada `read`
  (`[{file_path, offset, limit}, …]`; un read por archivo en la misma respuesta
  en proveedores cuyo esquema de read admite solo cadenas de ruta), registrado como
  `located_sites`: una sesión grabada de Gemini 3.8 Flash localizó archivos con
  grep 13 veces y aun así los leyó ventana a ventana (63 lecturas, 20 de
  28 archivos leídos dos veces o más). Las descripciones de `read` y `grep` ahora dicen
  qué es el batch —todos los archivos y rangos que vas a tocar, antes de editar,
  en una sola llamada— y el pie de la lectura por ventanas pide una lectura más amplia
  en lugar de la siguiente ventana. Las reglas compartidas ahora declaran una vez el orden de trabajo sobre archivos
  (`# Tool Calls`: enumerar solo cuando se desconoce el alcance → localizar
  cada sitio → una etapa de lectura de ventanas `{file_path, offset, limit}`, ≤10 por
  llamada → todas las ediciones en una respuesta → una verificación) y eliminan las
  frases que antes decían partes de eso en tres lugares; las descripciones de `read`,
  `grep`, `edit`, `apply_patch` y `code_graph` se reducen a ese
  contrato (code_graph de ~150 a ~90 palabras), y el marcador de límite inteligente de una lectura
  por ventanas nombra la forma de ventana localizada; una pasada adicional recorta
  la prosa de parámetros que repetía las reglas o detalles internos (`Skill`,
  `find`, `cwd`, `git`, `code_graph.mode`, `grep.path`/`text`,
  `include_noise`, la guía rápida de PowerShell de shell y `timeout_ms`): la superficie de
  herramientas de Lead baja de 13.4 KB a 12.7 KB. Ejecuciones de ocho tareas con GPT-5.6 antes
  y después se mantienen en 8/8 con el mismo número de rondas, tiempo y costo; la
  única regresión encontrada por el camino (una ronda de copia de seguridad para entradas de solo lectura y
  sondeos de `git log` tras recortar dos cláusulas de protección) está restaurada. La
  regla de copia de seguridad ahora dice dónde va la copia —en la misma respuesta que la primera
  inspección, nunca en una ronda propia— porque "inside the first inspection
  call" hacía que GPT-5.6 abriera 2.8 rondas solo de copia de seguridad por ejecución de ocho tareas cuando la
  primera inspección era una llamada `read` o `git`; con la redacción corregida
  no abrió ninguna y agrupó cada copia con esa inspección. El
  recordatorio serial ya no trata un array dentro de una sola llamada como un batch: una
  revisión grabada de Gemini 3.8 Flash ejecutó quince rondas de una llamada, alternando
  llamadas `git` de uno y dos comandos, y el aviso nunca se activó porque cada ronda
  de array reiniciaba la racha. La comprobación de procedencia también recuerda seis rondas
  en lugar de dos, de modo que una lista de archivos de `git diff --name-only` recorrida un elemento
  por ronda ya no hace que cada elemento se tome como derivado de lo que el diff anterior
  mostró. Dos recordatorios de runtime más:
  `late_locating` (una búsqueda tras una lectura que no tomó nada de
  ella) y `located_sites` entregando una ventana por sitio localizado
  —filas `(Lstart-end)` de code_graph incluidas— divididos en varias llamadas read
  pasados diez. Los archivos de política de rutas
  (`rules/routes/*.md`) ahora también declaran un `turn-reminder:` de una línea (leído
  una vez en el bloque `<system-reminder>` final del turno del usuario, antes de la
  primera respuesta del turno) y un `round-reminder:` de una línea junto a sus
  reglas estáticas; el bucle del agente resuelve este último por proveedor/modelo y
  llega al modelo tras cada ronda de herramientas —como mensaje de sistema con alcance de turno de Anthropic
  (`clear_at: next_user_message`) en `anthropic-oauth`, el
  patrón que Anthropic documenta para Claude Fable 5.1, o como `<system-reminder>`
  de runtime tras las rondas de una sola llamada en el resto (`per_round`). El
  recordatorio de Fable 5.1 pasa de una constante de proveedor codificada a los
  archivos de ruta; los historiales grabados bajo la frase anterior la reproducen
  byte a byte. Un archivo, `routes/common.md`, lleva los recordatorios de batching
  de todas las rutas (un archivo sin restricciones es la base; un archivo que nombra
  `models:` o `providers:` se suma a esa línea para sus rutas en lugar de
  reemplazarla) —
  Gemini va una llamada por ronda una vez llegan los resultados de herramientas, Grok
  agrupa llamadas pero nunca usó argumentos de array: sus esquemas de herramientas aplanados
  conservaban solo la rama escalar de cada campo de uno-o-varios
  (`read.file_path`, `grep.pattern`, `git.command`, …). El aplanado de Grok
  ahora conserva la rama de array de esos campos (un valor viaja como array
  de un elemento) y lo indica en la descripción del campo, de modo que el contrato de
  batching también se cumple en ese proveedor. Las reglas compartidas ganan una
  sección `# Parallel Tool Calls` que declara el contrato claramente (sesiones grabadas de
  Gemini 3.8 Flash emitieron una llamada por ronda en 105/105 rondas;
  con la sección en su lugar una ejecución headless agrupó cuatro archivos y git en
  una respuesta). Las reglas ligadas a proveedor/modelo se cargan desde `rules/routes/*.md`
  mediante frontmatter `providers:` / `models:` y se renderizan tras las reglas
  compartidas en BP1.
  `MIXDOG_ANTIGRAVITY_DUMP_DIR=<dir>` escribe cada cuerpo de solicitud de Antigravity
  (contenidos, herramientas, configuración; nunca cabeceras ni tokens) para inspección del tráfico,
  el equivalente en Gemini de `MIXDOG_OAI_WS_DUMP_DIR`; `mixdog exec` también
  pasa `MIXDOG_XAI_CACHE_TRACE` y `MIXDOG_XAI_RESPONSES_CACHE_SCOPE`
  para sondeos de caché de xAI.
- Las solicitudes de xAI Responses ya no envían un `prompt_cache_key` por sesión de forma
  predeterminada (`MIXDOG_XAI_RESPONSES_CACHE_SCOPE` ahora es `none` por defecto, el cuerpo
  literal de Grok Build): la clave de sesión dividía la caché del servicio en carriles
  y medía dos rondas en frío por ejecución frente a una, y ninguna reutilización de
  prefijo entre sesiones. `session` y `prefix` siguen siendo seleccionables.
  `MIXDOG_ANTIGRAVITY_FC_MODE=AUTO|ANY|VALIDATED` anula el modo de llamada a funciones
  de Antigravity para ejecuciones A/B, y
  `benchmarks/terminal-bench-2.1/analysis/tool-batching-by-model.mjs` informa de
  las tasas de llamadas múltiples y de argumentos de array por modelo a partir de `agent-trace.jsonl`.
- `mixdog exec` vincula la cuenta OAuth seleccionada en el pool de
  cuentas de proveedor del host (la credencial que escribe hoy el inicio de sesión), recurriendo a la
  única credencial heredada; antes solo se aceptaba el archivo heredado o una
  `*_CREDENTIALS_PATH` explícita, así que los hosts solo con pool fallaban con
  "credentials are unavailable". `mixdog exec` además ya no se queda 2–4 minutos
  después de su respuesta antes de emitir `result`: la eliminación de la raíz intacta se reintentaba
  en Windows durante todo el presupuesto de rmSync (50 reintentos lineales ≈ 128s, dos veces cuando
  la ruta del postmaster la reejecutaba) mientras el handle SQLite del registro de uso y el `pg.log`
  de un daemon de memoria en cierre seguían abiertos. El registro se cierra
  antes de la eliminación y exec pasa un presupuesto de 10 reintentos (≈5.5s)
  (`cleanup({ rootRemovalRetries })`); una raíz rezagada se deja al
  barrido periódico de huérfanos en lugar de al llamante.

## v0.9.169 - 2026-09-16

- Code Tidy: Instalar ahora descarga los motores principales (Biome, ruff, shfmt,
  shellcheck, PSScriptAnalyzer) con progreso, y la tarjeta integrada lista
  cada motor con su versión, lenguaje, origen y tamaño; los motores recogidos
  más tarde por un proyecto aparecen en la misma lista. Los motores que faltan en el momento de tidy
  se descargan automáticamente por defecto (`tidy.downloads` sigue respetando `ask` y
  `never`). PSScriptAnalyzer es una descarga gestionada verificada con sha256 desde la
  PowerShell Gallery en lugar de un módulo solo del host, y C# obtiene un ejecutor real
  de dotnet-format. Correcciones: se analizan las cabeceras de diff de rustfmt 1.9 y las rutas `\\?\`,
  los informes grandes de Biome ya no colapsan a cero hallazgos cuando la
  salida llega en fragmentos, la capacidad de corrección se clasifica mediante `biome explain`, y
  la regla de comentarios de historial solo elimina comentarios que son enteramente historial
  y nunca se extiende más allá del comentario (podía borrar la siguiente sentencia).
- Las filas de la barra lateral comparten una etiqueta de estado junto al título en elementos integrados,
  plugins, habilidades, servidores MCP, programaciones, webhooks y agentes: nada cuando
  está activado, y en otro caso `Not used`, `Not installed`, `Installing… N%`, `Failed`
  o `Not connected`. Los agentes desactivados conservan su línea de modelo.
- FastDirect se niega a reempaquetar o instalar un `app.asar` cuya clausura de
  dependencias de producción esté incompleta y recurre a una compilación completa, de modo que un
  actualizador roto (`Cannot find module 'graceful-fs'`) ya no lo hereda
  cada actualización incremental.
- Los workers de agentes que fueron recolectados ya no son resucitados por los escaneos de sesión
  ni por la lista de agentes del escritorio; las sesiones terminadas que se vuelven a registrar conservan su
  hora de finalización real, de modo que los arrendamientos caducan en lugar de reiniciarse cada hora.
- Los modos de orquestación `none`, `focused`, `balanced` y `swarm` sustituyen al
  workflow Solo y se eligen por sesión; los ajustes están localizados.
- Escritorio: los enlaces de rutas locales en markdown se abren en el editor, y el editor
  abre archivos fuera del proyecto.
- Browser Use serializa las instantáneas por página y refuerza las rutas de espera y
  captura.
- Computer Use: un renderer de overlay congelado se retira y reemplaza, el estado de
  recuperación de entrada sobrevive al cambio, y los fixtures del overlay ya no terminan
  antes de tiempo en una máquina de una sola pantalla.
- Shell: los hosts de PowerShell ya no bloquean de forma rígida `grep`, `sed` y `awk` en la
  comprobación previa; la descripción de la herramienta enruta en su lugar el trabajo de las herramientas dedicadas. Las reglas,
  habilidades, README y el nuevo `docs/context-efficiency.md` están actualizados.
- El repositorio se formatea con Biome 2.5.13 (`biome.json` fija el
  estilo existente), rustfmt, dotnet-format y PSScriptAnalyzer; se eliminan las importaciones
  sin usar, los helpers muertos y las exportaciones usadas solo dentro del archivo.

## v0.9.168 - 2026-09-16

- Cerrar una sesión de Computer Use siempre envía su propia solicitud de liberación. La
  liberación especulativa del temporizador de inactividad solía heredarse cuando aún estaba en
  curso, de modo que una liberación temprana rechazada podía dejar fijados los claims de worker y ventana
  de la sesión que se cerraba hasta reiniciar la aplicación.

- Overlay de Computer Use: dos controles, Detener y Reanudar. El botón de pausa ha
  desaparecido (tocar el escritorio ya cede el control al usuario); la píldora ahora
  muestra por qué un control no está disponible o por qué falló una solicitud en lugar de
  reaccionar en silencio. Detener recupera un fallo de limpieza latente una vez que todos los workers
  de entrada han terminado, de modo que el host ya no necesita reiniciar la aplicación, y la
  confirmación de salida del worker espera hasta 5 segundos en lugar de 1.
- Computer Use captura una ventana desde su propia superficie renderizada en lugar de
  copiar el escritorio, con un presupuesto de captura acotado; una liberación de recursos
  sin confirmar retira ese worker. El teclado en segundo plano y type se comprueban
  antes de enviar cualquier entrada, de modo que una ruta no admitida no hace nada. Un nuevo
  comando espera hasta que se confirma la liberación de la sesión anterior. Detener también
  espera a la cancelación del turno del agente, independientemente de la limpieza de entrada nativa.
- Las esperas de Browser Use respetan la cancelación y se niegan a mezclar una URL con texto de un
  documento posterior; la restauración fallida de una captura de página completa es terminal. Los selectores
  CSS conservan los espacios interiores, rechazan conjuntos de coincidencias demasiado grandes y
  direccionan cada coincidencia de forma única. Las descargas concurrentes comparten un total de bytes
  por sesión; los avisos de aprobación describen acciones y direcciones, nunca valores de formularios.
- Code Tidy es un integrado instalable, como Office: Configuración → Integrado
  lo instala y lo activa, y la habilidad `code-tidy` maneja la herramienta `tidy`.
  Scan detecta los lenguajes de un proyecto y resuelve cada formateador o linter
  desde la configuración del proyecto, luego binarios locales del proyecto, PATH, o una
  descarga gestionada verificada con sha256 (ask, auto o never). Ejecuta Biome, ruff, clang-format,
  shfmt, shellcheck, StyLua, gofumpt, dprint, Air y Mago, además de las herramientas de la cadena
  rustfmt, gofmt y PSScriptAnalyzer, y aplica paquetes estructurales
  (eliminación de comentarios de historial, `debugger`, catch vacío, marcadores TODO) en 31
  lenguajes. `fix` es una simulación salvo que se indique apply, y las escrituras pasan por el
  mismo flujo que otras ediciones. Las licencias de los motores se incluyen con la herramienta.
- Los callers y callees de `code_graph` proceden de sitios de llamada analizados, no de la búsqueda de
  texto; las referencias con forma de llamada también usan esos sitios. Un binario de grafo
  más antiguo que no puede emitirlos falla con un remedio de reconstrucción en lugar de una respuesta
  vacía. Las filas del esquema usan un único vocabulario de tipos, marcan exportaciones, muestran
  firmas y anidan los miembros bajo su padre. `find_symbol` prefiere un
  archivo de implementación a un `.d.ts` acompañante e informa cuando la
  declaración está fuera de los archivos solicitados. Los tokens de identificador proceden de
  el árbol de análisis, así que un nombre que aparece solo en un comentario ya no cuenta
  como referencia. Solidity, Haskell y HCL se suman al conjunto de extracción con
  aristas de importación (24 lenguajes de extracción, 31 analizados). Los datos de sitios de llamada viven en
  una caché auxiliar para que la caché principal del grafo mantenga el mismo tamaño.
- El binario nativo del grafo incorpora tree-sitter 0.27 y ast-grep 0.45.3, añade los
  modos `--scan`, `--langs` y `--outline`, y extrae símbolos, importaciones
  y tokens de identificador a partir de reglas YAML.
- El esquema alternativo por grafo del editor de escritorio analiza las nuevas filas de símbolos en
  un esquema anidado con iconos de tipo.
- Las preguntas de estructura (exportaciones, firmas, miembros, callers, importadores) van
  a `code_graph` antes que a `read` o `grep`; la redacción de paralelismo del
  flujo de herramientas es una sola regla.
- El mantenimiento de la memoria ya no promueve resúmenes de conversación a instrucciones
  permanentes: no hay un tercer ciclo. El ciclo 2 revisa el historial de búsqueda en busca de
  duplicados y linaje sin reescribir resúmenes. La memoria permanente sigue
  curada por el usuario mediante `memory`; `recall` busca en todo el historial por defecto,
  incluidas las filas archivadas previamente.
- El uso de Antigravity Gemini muestra ventanas compartidas de 5 horas y semanales del
  resumen de cuota de la cuenta, no contadores de catálogo por modelo, y las solicitudes usan el
  canal diario sin conmutación automática de host.
- El panel Agentes expande solo las filas que abres, muestra un recuento de descendientes en
  el lead, y dice "Waiting for agents" mientras los descendientes siguen
  trabajando en lugar de tratar al padre como inactivo o completo.
- El compositor ofrece una pequeña paleta de comandos de barra para los comandos frecuentes
  (`/new`, `/model`, `/compact`, `/context`, `/goal`, `/inherit`, `/fast`);
  el registro completo sigue funcionando cuando se escribe directamente.
- Las menciones de archivos en la conversación siguen siendo texto sin formato hasta que la ruta se confirma
  en el Proyecto propietario; las carpetas y los documentos siguen abriéndose en el SO, y las
  aperturas del editor pasan un token de acceso.
- La lista de uso de la barra lateral alinea etiquetas de proveedor, medidores, porcentajes y
  horas de reinicio en una sola cuadrícula; el catálogo de modelos conserva siete recientes.
- Una sesión nueva espera a que terminen los guardados de ajustes pendientes, y las herramientas MCP
  que salieron del catálogo actual no se llaman a mitad de turno.

## v0.9.167 - 2026-09-15

- El inicio de sesión informa de qué herramientas de shell comunes están presentes ("Shell tools
  at startup"), medidas en el shell de inicio de sesión en POSIX y en el PATH del proceso
  en Windows, de modo que un modelo ya no adivina `python` frente a `python3` ni llama a
  `file` donde no existe; una respuesta desconocida no muestra nada.
- `read` renderiza una sola vez las ventanas superpuestas de un archivo, ya no informa de rangos
  de edición no leídos como ya entregados, y nunca hereda una marca obsoleta de
  cuerpo completo entregado tras cambiar un archivo; las lecturas de array respetan su opción
  sin stub y la descripción indica los límites reales de salida.
- `git` ejecuta como array ordenado (hasta 10) los comandos encadenados con `&&` en lugar de
  rechazarlos, y reconoce repositorios bare.
- La caché de lectura de sesión respeta la lista de herramientas permitidas, detecta cambios solo de `ctime`,
  nunca almacena un cuerpo capturado antes de un cambio a mitad de lectura, mantiene separadas
  las pistas de offset públicas y heredadas, y cubre las lecturas de array públicas.
- Los arrays de `web_search` mantienen marcados como errores los fallos parciales y totales.
- Las reglas y las descripciones de herramientas integradas son más cortas con el mismo comportamiento: la
  descripción de `shell` lleva el mapa comando→herramienta y prohíbe nombres de herramientas como
  comandos de shell; la guía de `timeout_ms` cubre las comprobaciones desechables; la guía de Lead
  que solo se aplica con la herramienta `agent` se omite de los workflows sin delegación;
  las reglas piden en una sola respuesta cada acción independiente que la evidencia actual
  requiere, parchear directamente a partir de evidencia decisiva, una
  muestra antes de la lógica de análisis, y porciones acotadas para datos grandes o binarios.
- Runtime de escritorio sincronizado con el trabajo actual del arnés de navegador y equipo,
  y pruebas de contrato de herramientas reforzadas en consecuencia.

## v0.9.166 - 2026-09-14

- Studio reconoce la cuenta de ChatGPT seleccionada tras el inicio de sesión del proveedor y
  los cambios de cuenta, usando la misma ruta de credenciales que el chat sin recurrir a
  las credenciales de otra cuenta.

## v0.9.165 - 2026-09-14

- El dock de Control de código fuente mantiene su ventana de filas ligada a la lista en vivo: un
  dock reconstruido (cambio de pestaña, de superficie de primera ejecución a lista) ya no se desplaza a
  filas vacías.
- Los recursos de versión de macOS se suben mediante el script de borrar-y-reintentar en ambas
  arquitecturas, de modo que una ejecución de recuperación ya no falla por un recurso que ya
  existe en el borrador oculto.
- Puerta de publicación: todos los carriles pasan en verde en los runners alojados. Linux instala
  NanumGothic para PDF en hangul y el LibreOffice actual para las revisiones
  renderizadas; la comprobación de cursor de Windows fija su preferencia de movimiento; las expectativas
  de las pruebas siguen los contratos distribuidos.

## v0.9.164 - 2026-09-14

- Se compactan las reglas compartidas y de Lead y las descripciones de las herramientas integradas al
  mismo comportamiento con menos tokens; la descripción de `shell` conserva solo su rol,
  el límite con las herramientas dedicadas de archivos/búsqueda/Git, y el contrato de
  tareas en segundo plano.
- Las ejecuciones headless (`mixdog exec`) declaran que ningún usuario interviene a mitad de la ejecución: la
  solicitud se trata como aprobada y se lleva a cabo hasta el final antes de informar,
  en lugar de detenerse a hacer una pregunta que nadie puede responder.
- `apply_patch` escrito en el shell ya no se reenvía al motor de parches;
  el modelo llama directamente a `apply_patch`/`edit`.
- Un Objetivo detenido se retira como uno completado: el siguiente prompt del usuario
  lo archiva, y confirmar una detención lo archiva de inmediato.
- Las estadísticas de uso atribuyen tokens y costo medidos por solicitud en el registro,
  y el explorador de uso del escritorio muestra el desglose resultante.
- Correcciones del protocolo del proveedor Cursor.

## v0.9.163 - 2026-09-10

- Se perfeccionan la localización de la interfaz, la selección del idioma de inicio, los menús nativos y
  el formato traducido; se mantiene actualizado el arranque de idioma web entre actualizaciones.
- Se refuerzan la propiedad de entrada de Computer Use y las comprobaciones de solo observación, se confirman
  los destinos de texto de Electron antes de escribir, y se mejora el manejo del cursor y de las sesiones.
- Se mejoran la búsqueda nativa de archivos y las lecturas por rango, y se evita que cálculos en curso
  invalidados o cancelados vuelvan a poblar la caché de resultados.
- Se incluyen benchmarks de búsqueda, cobertura de regresión, auditorías de localización y
  entregables generados de proyectos y documentos.

## v0.9.162 - 2026-09-09

- El diálogo Establecer un objetivo se abre centrado en el panel cuyo compositor lo lanzó,
  atenuando solo ese panel; los paneles hermanos permanecen visibles y utilizables y la barra
  de título ya no se atenúa. Fuera de un panel recurre a la capa de la ventana.
- Un panel con foco ya no cubre el tirador de división de su propio borde: un panel
  de navegador (o cualquier panel con foco) se puede redimensionar de nuevo desde su borde izquierdo/superior.
- Web fetch informa de una etapa que agota el plazo total como
  `FETCH_TIMEOUT` en lugar de `STAGE_TIMEOUT`.
- Computer Use usa por defecto la entrega en segundo plano para la entrada semántica admitida;
  `foreground_unavailable` ahora pide al usuario que active la ventana de destino
  en lugar de describir un fallo de bloqueo de primer plano.
- La ejecución de la versión v0.9.162 se detuvo en la puerta de pruebas y no publicó nada; sus
  notas siguientes se entregan con esta versión.

- Mixdog ahora tiene licencia Apache-2.0 en lugar de MIT. Los componentes
  de terceros conservan sus licencias existentes y avisos de atribución.

- Browser Use y Computer Use preguntan una vez por sesión antes de su primera llamada
  en vivo. La primera llamada `browser`/`browser_devtools` o `computer` que hace un modelo
  en una sesión pasa por el aviso de aprobación de herramientas con la acción que quiere
  realizar; permitirla cubre el resto de la sesión, rechazarla devuelve el
  motivo al modelo con la instrucción de no reintentar, y un reinicio vuelve a
  preguntar. Las sesiones sin interfaz de aprobación (headless, propiedad de un agente) no se someten a esta barrera.
  `setup set_first_use_approval name:browser|computer enabled:false` lo desactiva
  por capacidad, y `MIXDOG_BRIDGE_FIRST_USE_APPROVAL` lo anula por
  proceso.

- Browser Use integra dos gestos en los que tiene al lado. Una casilla o un
  radio se establece con `fill` y `checked` en lugar de `text` —para un control,
  un elemento de `fields` o un paso de `sequence`—, así que la acción `check` separada ha
  desaparecido; y `forward` ha desaparecido, ya que la instantánea anterior ya mostraba la
  URL a la que hacer `navigate`, mientras que `back` sigue siendo un gesto. `locate` y `extract`
  se mantienen: el primero es una búsqueda visual (por píxeles) sin equivalente semántico, el
  segundo lee filas entre marcos y shadow roots abiertos a los que `evaluate`
  no llega.

- `capture` de Computer Use elimina sus parámetros `quality`, `maxWidth` y `max_ocr_words`:
  se aplican los valores predeterminados ajustados del host (calidad JPEG, ancho de reducción y un
  límite de palabras OCR que el presupuesto de elementos ya acota), y el detalle ilegible es un
  `zoom` en lugar de una recodificación. Los filtros de elementos (`query`, `role`,
  `visible_only`, `include_noninteractive`, `continuation`) y la geometría de movimiento de
  `window` ahora dicen lo que hacen en lugar de ir en el esquema sin explicación.

- Browser Use y Computer Use declaran su peldaño de la escalera de herramientas allí donde
  el modelo decide. La descripción de `browser` abre con "last resort: prefer
  web_fetch, an MCP tool, or a CLI in shell", `computer` con "last resort
  after an MCP tool, shell/CLI, and Browser Use; never a stand-in for a page
  action browser refused", y las reglas compartidas y ambas habilidades llevan la misma
  escalera, de modo que un servicio con API o CLI se alcanza a través de ella en lugar de
  una pantalla. Ninguna descripción creció: la escalera sustituyó redacción que las habilidades
  ya poseían.

- Browser Use son dos herramientas. `browser` conserva el trabajo diario con páginas —navigate,
  snapshot, read, click, fill, formularios, diálogos, pestañas, descargas, lecturas de consola y
  red—, mientras que los controles de desarrollador `emulate`, `cookies`,
  `storage`, `intercept`, `init_script` y `performance` pasan a la herramienta diferida
  `browser_devtools`, que maneja las mismas páginas e inicios de sesión y
  carga su esquema en su primera llamada. El esquema diario elimina los 33
  campos que solo usaban esas acciones (atributos de cookies, geolocalización, limitación de CPU,
  cuerpos de intercept, opciones de trazas), las notas de campo de cada herramienta nombran
  solo sus propias acciones, y una llamada que llega a la herramienta equivocada se rechaza
  indicando la herramienta a llamar. El host, su registro de acciones, la política de aprobación y
  el arnés de integración mantienen el único contrato de acciones compartido.

- Los esquemas de herramientas integradas declaran solo contratos. Las descripciones y notas de campo
  de las herramientas `office`, `computer`, `media` y `setup` eliminan las frases de método y
  política que sus habilidades ya poseen —batching, cuándo hacer snapshot o
  `describe`, corregir una auditoría en el mismo turno, reutilización de `design.content`, manejo de
  macros, no reorganizar, que el contenido de pantalla nunca autoriza una acción,
  sondeo de video, el procedimiento de aprobación de borrado—, lo que elimina unos 2.2 KB
  (office −878 B, computer −492 B, media −432 B, setup −424 B) de la superficie de herramientas
  enviada en cada turno. Las habilidades pptx, xlsx y pdf ahora llevan las
  reglas que vivían solo en el esquema (un batch de operaciones conocidas,
  `describe` solo para un campo desconocido, contenido de documento no confiable), y la
  habilidad computer-use declara el contrato de llamada una vez en lugar de repetir cada
  frase del esquema.

- Browser Use necesita menos llamadas por tarea. `click`, `fill`, `type`, `select`,
  `hover`, `upload` y `scroll` —y cada elemento de `fill.fields` y paso de
  `sequence`— aceptan un `target` sin instantánea (`{role, name}`, `{name}`
  o `{selector}`) en lugar de un `ref`: el host observa la página por sí mismo,
  actúa solo sobre exactamente una coincidencia (varias coincidencias de subcadena se resuelven en la
  única literal), y un destino ambiguo falla con los candidatos y
  sus refs nuevas. `query` en `snapshot`, `read` y `wait` hace coincidir palabras clave
  separadas por espacios con OR (las coincidencias de todas las palabras van primero) y admite
  expresiones regulares `/pattern/i`, y un filtro que no coincide con nada indica
  cuántos elementos o caracteres estaba filtrando. Los controles transparentes o con
  pointer-events:none ya no se rechazan de plano: una casilla oculta
  se hace clic en ella a través de su etiqueta, y la protección del destino de entrada acepta
  la activación de la etiqueta. `fill` en un editor `contenteditable` reemplaza el
  contenido como entrada tecleada sobre un seleccionar-todo en lugar de sobrescribir su DOM.
  Las respuestas indican "No observable change" cuando un gesto dejó intactos el documento, la URL
  y los valores de los controles, `brief:true` lista solo los elementos nuevos
  o cambiados desde la observación anterior, los errores de consola se informan una vez
  cuando son nuevos, y una postcondición que ya se cumplía es una advertencia en lugar de un
  error. Las instantáneas marcan los inputs de archivo con `file-input`, `accept=…` y
  `multiple`; las capturas de página completa anclan los elementos fijos y sticky en el flujo
  para la captura; y las cookies de sesión se almacenan cifradas con el llavero
  del SO y se restauran al iniciar, de modo que los inicios de sesión sobreviven a un reinicio de la aplicación.

- Los elementos sobre el campo de entrada del prompt —cápsula de Objetivo, progreso del runtime, aprobación
  de herramientas, la barra de contexto del borrador y la ranura de revisión del turno— ahora vive en un solo
  `ComposerDock`, y la transcripción ya no oscila cuando esos elementos se resuelven:
  la ranura de revisión permanece reservada mientras la primera lectura autoritativa del worker de un ámbito
  está en curso, de modo que un diff que llega después de mostrarse la transcripción ocupa la
  geometría existente en lugar de volver a redimensionar el viewport. El espacio liberado
  nunca se retiene con un temporizador. El host de escritorio también deja de releer una sesión
  entera tras cada prompt aceptado (la recuperación "missing baseline" del
  registro del daemon): una respuesta o trama de carril que repite la revisión que la proyección
  ya tiene es estado aplicado, no una línea base cruzada. Las alternancias de montaje/desmontaje
  de la cápsula de Objetivo se pueden atribuir con `MIXDOG_DESKTOP_PERF=1`.

- Una cápsula de Objetivo ya no aparece y desaparece por sí sola. Dos rutas de publicación
  producían el parpadeo: el pulso de ruta de 2s leía el registro de Objetivo sin procesar mientras
  el archivo de entrada del usuario de un Objetivo completado aún se estaba escribiendo, de modo que la
  cápsula retirada volvía durante un fotograma; y en Windows una lectura de Objetivo que
  caía dentro del reemplazo atómico del archivo (`EPERM`/`EACCES`/`EBUSY`, o la propia
  escritura en curso del runtime) aparecía como "sin Objetivo" durante ese fotograma. Las
  publicaciones de ruta ahora leen el Objetivo a través de la máscara del archivo de continuación de goal,
  y el almacenamiento de Objetivo responde a esas lecturas desde el último registro confirmado.

- Browser Use ya no se detiene a pedir aprobación: el diálogo de escritorio "Allow once"
  que protegía `upload` y el `clear` compartido de cookie/localStorage ha desaparecido, el
  campo `confirm` sale del contrato de la herramienta browser, y la habilidad browser-use
  elimina sus reglas de visto bueno en la conversación. `MIXDOG_BROWSER_CONFIRM_ACTIONS`
  y `MIXDOG_BROWSER_DENY_ACTIONS` siguen siendo la única forma de confirmar o rechazar
  acciones con nombre.

- La columna de lectura del panel —compositor, transcripción y el dock de Studio— ya
  no espera a que un panel de 1536px se ensanche: desde 768px mantiene 800px hasta
  que el panel supera los 1000px, y luego sigue el 80 % del panel hasta el límite de
  1000px en 1250px, de modo que las ventanas de 1536/1680 y 1920 con un panel lateral abierto
  dejan de quedarse en 800px, y un divisor que cruza el escalón ya no hace saltar
  la columna 200px.

- El panel Sesiones empieza con dos filas de lanzamiento fijas, `New task` y
  `New Studio`, ancladas sobre la lista de sesiones. Por tanto Studio sale del
  carril de actividad: su entrada de carril solo de lanzador y las excepciones de lanzador en
  el diseño de vista lateral, el dock del panel y las alternancias del dock se retiran, y un diseño
  de carril guardado elimina el id `studio` al cargar.

- El destino Workflows del carril de actividad se integra en el panel Proyectos: una
  barra de herramientas `Project | Workflow` —el selector de secciones del panel Extensiones, ahora
  compartido como un componente `SidebarSectionToolbar`— alterna entre la lista de
  proyectos y los paquetes de workflows, agentes predeterminados y definiciones de agentes; el
  `+` del encabezado sigue a la pestaña Project; `/workflow` y `/websearch` abren la
  pestaña Workflow; y un diseño de carril guardado elimina la vista `workflows` retirada
  al cargar.

- El kit de la habilidad pptx gana un vocabulario de diseño al estilo de los sistemas de diseño
  basados en tokens: `palette()` deriva tres intensidades de línea (`lineSubtle`,
  `line`, `lineStrong`) y cuatro colores de estado (`T.state.positive | warning |
  critical | informative`, cada uno como `solid` / `weak` / `text`, con contraste
  garantizado y mantenidos por debajo de la banda saturada del revisor para que una columna de veredicto
  nunca active `accent_hue_overuse`); cada distancia se sitúa en una escalera de espaciado
  (`SPACE`) nombrada por relación (`GAP.bind` / `within` / `between`, `GUTTER`,
  `PAD`, `M`); cada rol de texto lleva un interlineado fijo; los portadores repetidos
  (badge, callout, serie de chevrones, stat, tabla) leen su anatomía de `SPEC`
  con variantes de `tone`, un paso de escala `stat` y un helper `statBand()`; los iconos
  se asignan a cuatro bandas de tamaño; y un nuevo `references/writing.md` fija las reglas de frase,
  registro, número, fecha, dinero, unidad y espacio de traducción, enlazado
  desde las habilidades docx y xlsx. Cada portador de spec firma su forma, y el
  recibo de composición lee las firmas de vuelta (`slides[].specs`,
  `deck.specs`: recuento, diapositivas, variantes, anatomías) de modo que un portador cuyo tamaño
  de texto o tipografía derivó entre diapositivas aparece como una segunda anatomía.

- Los tokens de diseño de Office derivan los mismos cuatro colores de estado (`positive`,
  `warning`, `critical`, `informative`, cada uno con un campo `Weak` y un paso
  `Text`, con contraste comprobado frente al lienzo, el panel claro y el campo);
  las puertas de decisión de docx y xlsx dibujan Release y Stop con los estados positivo y
  crítico en lugar de un tinte literal y el segundo acento, y el `calloutTone` de una sección de
  `compose_document` coloca su callout sobre un estado.
  El área de impresión de un panel de `compose_sheet` ahora sigue al panel de decisión,
  de modo que una puerta Stop en una columna más allá del lienzo ya no se corta de la
  página renderizada y exportada.

## v0.9.161 - 2026-09-06

- Las auditorías de Office miden Arial, Helvetica, Times New Roman, Courier New,
  Calibri, Cambria y Georgia en sus tipografías abiertas métricamente compatibles
  (Liberation, Arimo/Tinos/Cousine, Carlito, Caladea, Gelasio) siempre que
  el original no esté instalado, en lugar de informar de que la fuente no está disponible
  y aproximar el ajuste: una máquina Linux con las tipografías Liberation ahora
  audita una presentación igual que Windows. El paquete raíz gana los carriles `test:slow` y
  `test:live`, y los carriles de runtime de CI instalan las tipografías Liberation.

- Los commits de Control de código fuente toman un resumen escrito a mano más una descripción
  opcional: los preajustes de mensaje de commit, las comprobaciones de formato, el autocompletado y la generación
  con IA salen de la tarjeta Git y GitHub y del formulario de commit, y las preferencias heredadas
  `desktop.git` no se leen ni se escriben.

- Computer Use elimina el editor de autorización del lado de los ajustes (bloqueo de ventana y
  acción, caducidad): sigue sin restricciones por defecto con las protecciones permanentes —
  protecciones de entrada, manejo de elevación, toma de control del usuario, protecciones del entorno—
  y un archivo de autorización guardado ya no puede caducar hasta producir un
  bloqueo. El estrechamiento en proceso sobrevive para un host embebido mediante
  `MIXDOG_COMPUTER_POLICY_FILE` y `host.updateAuthorization`, no se persiste nada,
  y la exportación de diagnósticos de fallos se mantiene. La herramienta gana
  `wait_for_user`: cuando el usuario toma el control, el modelo espera un
  intervalo acotado y captura un estado nuevo después en lugar de adivinar
  los permisos.

- Cada tarjeta de Extensiones e Integrados abre el mismo diálogo de detalle: placa de
  identidad y título, secciones con un mismo ritmo, un pie de diálogo con acciones jerarquizadas y la
  acción destructiva a la izquierda, un único estilo de botón de acción; y los diálogos de
  añadir/editar de Proyectos se suman. La tarjeta Git y GitHub lleva la cuenta de GitHub
  (inicio de sesión de gh por código de dispositivo); la tarjeta de Proveedor local
  lista los modelos instalados con tamaño, contexto y estado de ejecución, una sección
  Carga de modelos para la descarga por inactividad, y datos en vivo (compilación del runtime, GPU,
  memoria libre, servidor), mientras que la reparación y la verificación siguen guiadas por el chat
  a través de la habilidad local-provider. Los datos de estado/plataforma salen de los diálogos
  porque el control del encabezado y la insignia de la lista ya los indican. Las
  hojas de estilo de extensiones se dividen en `extension-list.css`,
  `extension-dialog.css`, `extension-editors.css` y `rail-controls.css`.

- Objetivo: reanudar un Objetivo en pausa e iniciar su tarea aprobada son una sola escritura
  duradera: `resume` acepta actualizaciones y adiciones de tareas, marcar una tarea
  `in_progress` reanuda el Objetivo, y la mera contabilidad nunca concede
  aprobación. El estado de un Objetivo en pausa llega al modelo cuando se prepara la
  solicitud, tras la hidratación, en lugar de un recordatorio puntual en la respuesta del usuario,
  de modo que ningún turno puede perder el hecho de que un Objetivo está esperando.

- Los teléfonos sincronizan sus vistas al reconectar: tras el handshake seguro el
  navegador pide al escritorio una línea base coherente de sus sesiones abiertas
  (instantánea, lista de sesiones, pool de agentes, estados de sesión) y las publicaciones en vivo
  se retienen hasta que llegue, de modo que un teléfono reconectado ya no pinta una
  transcripción obsoleta ni pierde el final de un turno. La transcripción entregada a los teléfonos
  omite el material de reproducción del proveedor tanto en deltas como en líneas base.

- La creación de tareas nuevas sobrevive a una conexión remota caída: cada solicitud
  lleva un recibo duradero, de modo que un reintento tras un tiempo de espera o una reconexión cae en
  la misma sesión reservada en lugar de crear un duplicado, y el observador del
  almacén de proyectos se recupera por sí solo y reconcilia el catálogo mientras está
  caído.

- Las conversaciones y las barras de pestañas se muestran sin saltos: una transcripción visitada
  se muestra una vez que sus filas visibles y su desplazamiento final coinciden entre fotogramas (acotado por
  un segundo, de modo que el streaming o una fuente lenta nunca la ocultan), y una barra de pestañas
  decide el desbordamiento a partir del diseño de destino en lugar de una pestaña a medio crecer.

- Las acciones del catálogo de Proveedor local (`searchLocalProviderModels`,
  `inspectHuggingFaceModel`, `registerHuggingFaceModel`) existen en la
  superficie de sesión en la que el daemon las resuelve, de modo que una llamada de setup enrutada por
  el escritorio ya no falla como acción de sesión no disponible.

- Los catálogos de idioma de la interfaz de escritorio vuelven a estar en sintonía con el renderer: las cadenas
  que las vistas de control de código fuente y los comandos de barra leen mediante `t()` faltaban
  en todos los catálogos (la pestaña decía "History" en coreano), las frases en coreano del paquete
  de traducción heredado retirado se migran a `ko.json` de modo que las etiquetas
  dinámicas ("Ln 42", "Callers of …") se traducen de nuevo, y las cadenas de menús
  y diálogos nativos se generan a partir de los mismos catálogos. El coreano está
  completo; los otros diez idiomas recurren al inglés para las frases más nuevas
  hasta que se traduzcan.

- La compilación del importador de navegador reemplaza una copia upstream a medio escribir bajo
  TEMP en lugar de fallar con ella. Arnés de pruebas: las suites del renderer pueden importar
  módulos que arrastran una hoja de estilos de función (una importación `.css` se resuelve en un
  módulo vacío bajo Node), la comprobación de importación del daemon del artefacto compilado se ejecuta en
  el carril live tras una compilación, y los fixtures de rutas del almacén de ajustes se resuelven
  en la gramática de rutas propia del host.

- La habilidad y el runtime de pdf adoptan la disciplina de inspeccionar primero de las
  habilidades de PDF de referencia. Lectura: una instantánea informa `encrypted` y
  `passwordRequired` en lugar del propio error de pdf-lib, `open`/`snapshot` con
  `password` leen el texto de un archivo bloqueado para esa llamada sin conservar la
  contraseña, toda edición en un archivo cifrado apunta a `secure` → decrypt,
  las páginas llevan su tamaño y rotación, los marcadores vuelven bajo `outline`
  con la página que abre cada uno, y la extracción de texto (instantáneas de office, adjuntos
  del chat, la herramienta read) conserva los finales de línea como saltos de línea para que los párrafos y
  las filas de tabla sobrevivan. Formularios: los campos exponen el tipo
  `text|checkbox|radio|dropdown|optionlist`, `options`, `readOnly` y
  `multiline` que necesita un rellenado; `fill_form` nombra un campo u opción desconocidos
  junto con lo que existe e informa `filled`; `add_form_field` y
  `create` aceptan `optionlist`, `required`, `readOnly`, `maxLength` y
  `fontSize`; el lint señala un recuadro demasiado pequeño para usarse (`formIssues` en create,
  `field_too_small` en `issues`); `preview_fields` escribe una copia con cada
  campo y cualquier recuadro propuesto delineado y nombrado para que un renderizado muestre la ubicación
  antes de rellenar; un desplegable o lista con opciones en coreano ya no
  falla en la creación porque el widget se pinta con la tipografía incrustada desde
  el principio; y un campo multilínea usa por defecto 11 pt en lugar del
  tamaño automático de pdf-lib, que dibujaba la primera línea enorme y descartaba el resto.
  Tipografías: `create`, `add_text`, `watermark`, `fill_form` y OCR incrustan
  una fuente Unicode instalada por sí solos cuando el texto es coreano, CJK,
  cirílico o griego (`pdf-fonts.mjs`; `fontPath` sigue eligiendo; `detect`
  nombra la tipografía como `portable.pdfUnicodeFont`). Escritura: `create` ajusta
  la prosa sin espacios por carácter, respeta `\n`, ajusta las celdas de tabla y hace crecer
  las filas, repite el encabezado tras un salto de página, numera la salida de varias páginas,
  y acepta `columnWidths`, `level` de encabezado, `align` de imagen, `orientation`,
  `footer` y más tamaños de página. Edición: `merge_pdf` acepta `sources:[path | { path,
  pages, title }]`, `index` y `bookmarks:true`; `add_bookmark` escribe una
  entrada de esquema; `extract_pages` escribe en `output` y `split_pages` un archivo
  numerado por página o cada `every` páginas sin tocar el documento de la sesión;
  `extract_attachment` hace viaje de ida y vuelta de archivos incrustados; `rotate_pages`
  se suma a la rotación actual; `delete_pages` conserva una página; `compress`
  informa `bytesBefore`/`bytesAfter`; `add_text` acepta `align:'center'|'right'`
  y numera un archivo existente mediante `{page}`/`{pages}`; `highlight` marca
  cada coincidencia de `find` (o un recuadro; `wholeWord`, `regex` y `first` la
  restringen) con una marca de fusión multiplicada que deja el texto legible; `add_link`
  coloca un enlace invisible sobre una coincidencia que abre una URL u otra página, o
  con `urls:true` hace que cada dirección http(s) del texto se abra sola;
  `stamp_image` se ajusta dentro de los márgenes salvo que se indique tamaño;
  `issues` ya no informa dos veces de una página escaneada y nombra el contenido activo
  (`active_content`: JavaScript, Launch, acciones al abrir, enlaces a archivos u
  otros esquemas no web) sin seguirlo. Análisis: `pdf-layout` con
  `query` devuelve solo las coincidencias con sus recuadros; sus cuadros de texto siguen
  la línea en páginas rotadas y para texto diagonal, y él y la instantánea informan de
  `origin` cuando el recuadro de una página no empieza en 0,0. Las marcas de `find` invierten la
  transformación de visualización para manejar tanto los desplazamientos de origen como las rotaciones
  de página de 90/180/270 grados sin reorientar el documento; `first:true` conserva el orden de
  filas del documento en cada rotación. El layout lista los
  enlaces de cada página (`url` o la `page` de destino) y añade las líneas de cada página (`lines`) y
  `boxes` (cuadrados pequeños marcados `checkbox`), que es lo que necesita rellenar un formulario
  sin campos; `pdf-tables` lee una tabla con bordes a partir de los
  rectángulos de sus celdas (`source:'ruled'`, celdas ajustadas intactas) antes de la
  suposición por alineación de texto (`source:'alignment'`) y escribe un CSV por tabla
  cuando se da `output:<dir>`, igual que `pdf-images` escribe archivos PNG e informa de
  dónde se sitúa cada imagen en la página; OCR ajusta
  cada palabra invisible a su recuadro para que la capa de texto conserve espacios sencillos. Las vistas
  previas de página (`render`, `qa`, `finalize`) dan a pdf.js sus fuentes estándar
  incluidas, de modo que una página en Helvetica o Times ya no se renderiza
  con letras espaciadas. El adaptador se divide en `pdf-writer`, `pdf-forms`,
  `pdf-draw` y `pdf-fonts`, y la habilidad se reescribe como inspect →
  create → edit → secure → verify con el requisito de qpdf (PATH o
  `MIXDOG_QPDF_PATH`), la salvedad de los bits de permisos y el límite del texto
  en el sitio declarados.

- La habilidad y el runtime de xlsx adoptan la disciplina de modelado que un lector espera
  de una hoja de cálculo: una auditoría de fórmulas neutra respecto al backend (compartida por `issues`
  portable y la revisión de calidad) informa de una referencia de hoja de varias palabras sin comillas,
  un vínculo a un libro externo, un porcentaje almacenado como número entero,
  un año con separador de miles y una cifra almacenada como texto
  en cualquier libro (además, como información, una hoja larga cuyo encabezado
  no está inmovilizado y una columna de tabla de números en General), y
  bajo `auditProfile:'financial-model'` una tasa en línea en una fórmula, una
  división sin protección, una fórmula aislada que rompe el patrón de su fila o columna,
  una referencia única más allá de la extensión poblada de la hoja (el error de uno que
  se recalcula sin quejas), un valor fijo dentro de una fila de fórmulas, y entradas
  indistinguibles de
  fórmulas, además de una entrada que lee una fórmula sin nota de origen y una
  comprobación de cuadre de la hoja Checks que evalúa FALSE, en ambos backends, ya que el
  `issues` de Excel ahora integra la auditoría compartida en los hallazgos propios del host. Las instantáneas
  exponen el formato numérico, la fuente, el color y el relleno de cada celda con estilo (los
  enteros BGR de Excel se normalizan a la misma forma RRGGBB), notas heredadas por celda y por
  hoja, tablas de Excel por hoja (los registros dentro de una son datos que la tabla
  origina, de modo que la auditoría pide una nota solo en las suposiciones fuera de ella),
  rangos combinados y paneles inmovilizados con la forma de Excel,
  booleanos como booleanos, el `defaultStyle` del libro y un
  resumen `document.conventions` (fuente predeterminada, fuentes en uso, formatos numéricos
  por columna, marcadores de entrada, entradas de muestra) para que una edición pueda ajustarse a las
  convenciones propias del archivo; `set_formula` pone comillas a los nombres de hoja de varias palabras que
  contiene el libro (y, en ambos backends, a cualquier nombre de varias palabras escrito
  antes de `!` y una referencia) e informa la `normalizedFormula`, el
  recálculo de LibreOffice devuelve un `status` con `totalErrors`, un `errorSummary` por
  tipo de error y celda, y las `unparsedFormulas` que LibreOffice reescribió en
  minúsculas, y `finalize` rechaza un libro cuyo recálculo encontró algún
  error incluso cuando se omitió la revisión. La habilidad reescribe sus reglas en torno a cero
  errores de fórmula, fórmulas en lugar de resultados pegados, especificaciones literales, suposiciones
  documentadas, la leyenda de relleno y ajustarse a las convenciones de un archivo existente,
  con `references/model-conventions.md` para colores, formatos numéricos,
  estructura, la hoja Checks y el origen de los datos.

- La habilidad pptx abre con una tabla de rutas —una presentación nueva es un script
  `author`, una presentación existente es `open` → `snapshot` → `batch`, y leer es un
  `snapshot` paginado o el extractor de código fuente— y resuelve las rutas de sus scripts
  mediante `${MIXDOG_SKILL_DIR}`, de modo que el QC de páginas, el revisor independiente y
  `source-extract.mjs` (movido a la habilidad con una prueba) se ejecutan desde cualquier
  Proyecto. La sección de edición nombra las trampas que el runtime realmente tiene:
  una diapositiva duplicada comparte su parte de gráfico con la original, la decoración
  de la plantilla se queda donde la dejó el recuento de líneas del marcador de posición, y un script
  que declara su propio `pres` hereda el lienzo de 10 × 5.625 in de pptxgenjs.
  Las habilidades docx, xlsx y pdf añaden los disparadores que los usuarios realmente escriben
  ("Word", "Excel", "PDF 읽어", "PDF 만들어"), y la habilidad docx dice cómo una
  instantánea muestra un salto de línea.

- La edición portable de PowerPoint resuelve el destino de relación de un gráfico como lo hace
  el paquete: pptxgenjs lo escribe como un nombre de parte absoluto
  (`/ppt/charts/chart1.xml`), que `set_chart_data` y las demás operaciones de gráfico
  sobre una presentación creada solían informar como parte ausente. Las instantáneas
  portables ahora conservan los saltos de línea y finales de párrafo como saltos de línea —el texto de formas
  y notas de una presentación, y el texto de párrafos, celdas, comentarios,
  revisiones, notas y controles de contenido de un documento de Word— en lugar de pegar "4주차" y
  "잔존율".

- Las barras de pestañas de los paneles animan las altas y los cierres con la temporización de las animaciones de la interfaz: una pestaña nueva crece
  desde la nada mientras sus vecinas se encogen, de modo que la serie nunca desborda la
  barra y retrocede, y una pestaña cerrada se colapsa en su sitio mientras las
  restantes se deslizan a su espacio en lugar de saltar. Un borrador promovido a su
  sesión sigue intercambiándose al instante, y la barra elimina su estado
  de retención de ancho sin usar.

- La creación en Office gana tres estructuras de calidad de salida: `author` y
  `batch` devuelven un `audit` medido (ajuste, límites, contraste, espaciado, paquete)
  con recuentos por diapositiva y un mandato de corrección en el mismo turno que cuenta sus rondas;
  `author` se niega a aceptar una presentación cuyas cifras no tengan ningún hecho detrás
  (`facts_gate`) salvo que el brief declare `facts: sample`, lo que lleva una
  divulgación de cifras ilustrativas a través de qa y finalize; y la habilidad pptx
  incluye `scripts/qc-pages.mjs`, un corrector por página que ejecuta una sesión nueva
  por diapositiva solo con la herramienta office y adopta su copia de trabajo únicamente cuando
  los defectos medidos de la página no crecieron y ninguna otra diapositiva cambió.

- Las habilidades dividen su línea de listado en una descripción de una frase y un
  disparador `when_to_use`; la lista de habilidades del modelo muestra `description — trigger`
  cortado a 250 caracteres, el editor de habilidades gana un campo Activador separado, el
  validador de skill-creator avisa cuando una línea de listado se va a cortar, y cada
  habilidad integrada se reescribe con la nueva forma.

- La isla de Objetivo de la sesión alinea su lista de tareas con el encabezado contraído,
  separa las filas con líneas finas y se contrae al hacer clic fuera o con Escape.

- La superficie del teléfono sigue la interfaz de la aplicación de escritorio: el indicador de contexto se sitúa junto al
  disparador de modelo del compositor, las marcas de la barra de herramientas comparten la familia lucide,
  y la hoja derecha se abre como una unidad de dock cuyo encabezado lleva los mismos
  conmutadores de vista que la franja del escritorio.

- Las habilidades integradas se distribuyen desde una fuente de habilidades incluida, y las guías de Office
  pasan a ser habilidades pptx, docx, xlsx y pdf condicionadas a la función que manejan.
  Configuración agrupa las habilidades, servidores MCP y hooks dependientes bajo su plugin
  o función integrada.

- Office crea presentaciones PPTX a partir de scripts de pptxgenjs con una guía de diseño,
  kit de helpers, menú de diseños y QA visual dirigido por el modelo, y tolera
  diferencias en el orden de los hijos de presentación y gráfico.

- Las llamadas a herramientas convierten los argumentos en texto JSON a la forma de su esquema declarado,
  incluidos los esquemas internos del registro.

- Browser Use divide la política de URL, pestañas, partición, ocultación de datos y script de instantánea
  en módulos dedicados; Computer Use refina el modelo del overlay,
  el backend de entrada y la coordinación de sesiones.

- El calentamiento de arranque del escritorio, la restauración del dock lateral, el momento de reinicio del uso, los archivos
  de descubrimiento propiedad del puente y la recuperación del transporte de sesión mantienen ágiles los arranques en frío
  y las reconexiones. Los despliegues FastDirect precalientan el runtime instalado.

- El ejecutor de pruebas separa los niveles rápido, lento y live con informes de tiempos;
  los almacenes de sesión cachean resúmenes de transcripción y barridos de listado; las utilidades de
  solicitud de proveedor refuerzan el manejo de protocolo de Anthropic, Cursor y OpenCode.

## v0.9.160 - 2026-09-02

- La TUI ahora instala su runtime Ink parcheado desde un recurso de versión con versionado.
  Las compilaciones de producción, los arneses de fotogramas y las sondas de carga resuelven el
  paquete instalado conservando el comportamiento personalizado de cursor, selección y renderizado.

- El arranque del escritorio ahora revela cascarones de panel utilizables antes de que termine la hidratación, más lenta, del
  catálogo y del runtime. Las superficies de Browser, Terminal, Editor y del dock lateral
  se restauran de forma independiente, con sondas de disponibilidad específicas y servicios del host
  diferidos que mantienen ágiles los arranques en frío.

- Browser Use y Computer Use ahora tienen módulos de host basados en roles en lugar de
  monolitos planos. Las acciones del navegador comparten enrutamiento explícito, ciclo de vida del guest y
  contratos de respuesta con un manejo más sólido de selectores de archivos y diálogos, mientras que
  Computer Use separa las responsabilidades de descubrimiento, observación, entrada, sesión, overlay y
  backend con una cobertura de seguridad ampliada.

- Los módulos de runtime de Office se organizan por roles de core, design, quality, portable,
  PDF, COM y benchmark. La composición libre, la selección de diseño guiada por referencias, las escenas de
  PowerPoint creadas y las comprobaciones de garantía renderizadas mejoran la
  calidad visual sin debilitar la salida editable ni los límites de las transacciones.

- Las sesiones de Anthropic OAuth ahora aprenden una versión mínima de CLI exigida por el proveedor,
  persisten solo actualizaciones seguras al alza y reintentan una vez la solicitud rechazada sin
  anular la configuración de versión explícita.

## v0.9.159 - 2026-09-01

- La aceptación de versiones de Windows ahora comprueba el inventario canónico de 16 elementos de ajustes
  en lugar del recuento obsoleto previo a la navegación.

- Computer Use ahora coordina los arrendamientos de destino en primer plano, recaptura tras
  transiciones de ventana, valida secuencias de acciones acotadas y expone un overlay de
  toma de control del usuario. Las rutas de captura, teclado, selección de destinos y recuperación se
  dividen en módulos específicos con mayor cobertura de host y puente.

- Browser Use gana registros con alcance de sesión y superficies persistentes por conversación.
  Las vistas de navegador, diff y utilidades pueden permanecer ancladas al dock lateral de cada
  conversación, mientras que las lecturas locales de archivos sustituyen la ruta duplicada
  retirada del explorador de carpetas.

- La compactación con contexto nuevo ahora lleva un traspaso de Memoria acotado, conserva la
  continuación del turno activo y el estado del sobre de herramientas, y mantiene estables los diseños de
  caché del proveedor a través de la compactación. La ingesta de Memoria proyecta la transcripción compactada
  de forma coherente en lugar de depender de la ruta rápida retirada.

- La generación de presentaciones de Office añade dirección creativa, gramática de diseño, flujo
  visual semántico, revisión estética renderizada y una puntuación de calidad de versión, de modo que
  la salida de las presentaciones es más variada y detecta antes las composiciones débiles.

- Baja bruscamente la rotación en la verificación y la infraestructura de versiones: el monolito de
  tool-smoke de 3,500 líneas ahora son catorce suites específicas de `node --test` bajo
  `scripts/tool-contracts/`, con aserciones frágiles de redacción exacta relajadas a
  contratos de frases clave, la selección de rutas de CI tiene una única fuente en
  `scripts/release-paths.mjs` tanto para la puerta de versión como para la planificación del despliegue,
  y una versión omite volver a ejecutar el carril crítico cuando la puerta ya
  verificó exactamente los mismos commits.

- Ya ninguna suite puede pudrirse en silencio: los monolitos de pruebas restantes
  (provider-toolcall, session-transport, shell-hardening) son suites por dominio
  bajo `scripts/`, la puerta de versión ahora ejecuta los contratos de tool-contract
  y de compactación (recall-fasttrack) en cada push controlado, y un
  barrido semanal `suite-health` ejecuta cada script `test:*`/`smoke:*` registrado
  mediante un catálogo de exclusión voluntaria que abre una incidencia con seguimiento al fallar.

## v0.9.158 - 2026-08-31

- El hub de Extensiones ahora ofrece a Git, Memoria, Browser Use, Computer Use, Office
  y voz un flujo coherente de instalación, progreso, activación y desactivación. Los runtimes
  opcionales se preparan bajo demanda, Office puede instalar LibreOffice mediante el
  gestor de paquetes de la plataforma, y desactivar la voz conserva los recursos descargados.
- El empaquetado del runtime de escritorio es más pequeño y determinista: las cargas de funciones
  opcionales quedan fuera de la aplicación base, el código del runtime se prepara una vez, los
  despliegues de instantáneas toleran ediciones concurrentes, y la CI de versiones comparte una única compilación
  de runtime multiplataforma con puertas explícitas de Git y Computer Use.
- Studio conserva los borradores por elemento y hace que la edición de detalles, la selección y
  las interacciones de teclado sean resistentes a la navegación. Los controles de uso de contexto y
  dictado por voz también informan de su estado actual de forma más coherente.
- La ruta de OpenAI OAuth deja desactivado por defecto el precalentamiento de prompts por WebSocket,
  evitando una solicitud de calentamiento innecesaria salvo que se active explícitamente.
- Terminal-Bench 2.1 publica la comparación completa `k=5` de Codex CLI con artefactos Harbor
  sin procesar, verificación de commits de origen, procedencia de costos recuperados y
  generación de informes reproducible.

## v0.9.157 - 2026-08-31

- Browser Use gana una división de host más pequeña y fiable entre pestañas, descargas,
  interceptación, permisos, instantáneas, informes de diálogos y ciclo de vida de páginas.
  La importación de perfiles de Chromium ahora incluye el descifrado sin conexión de cookies App-Bound v20
  mediante el importador nativo empaquetado, sin exponer secretos descifrados al
  renderer ni al agente.
- Computer Use se descompone en módulos acotados de captura, descubrimiento, selección de destinos,
  observación, entrada y worker. Una propiedad de recursos más justa, un estado posterior
  a la acción más reciente, protecciones de entrada más estrictas y escenarios de repetición ampliados hacen que
  las sesiones nativas y de Chromium de larga duración sean más rápidas y seguras.
- Memoria pasa a un runtime de embeddings E5 compacto con relleno incremental
  empezando por lo más reciente, compresión y retención de caché, clasificación léxica atenta al coreano y
  recuperación de workers inactivos. El antiguo addon nativo de tokens y la ruta
  heredada de modelo más pesado se eliminan del runtime distribuido.
- La recuperación de sesiones promueve el diario de puntos de control al límite de reanudación
  duradero, conservando el uso del proveedor, los anclajes de compactación, el traspaso de recall y
  la reproducción del thinking de Anthropic ante interrupciones, reintentos y reinicios sin
  duplicar contexto.
- La creación en Office añade planes de composición redactados por el modelo, una biblioteca de
  diseño reutilizable, vista previa de documentos y primitivas portables más amplias de Word, Excel y PowerPoint
  conservando las comprobaciones de garantía estructurales y renderizadas.
- Las superficies web de escritorio y móvil ganan Browser Use remoto, recepción de share-target,
  notificaciones push, edición y vista previa de documentos más ricas, restauración de arranque más
  silenciosa y actualizaciones de caché del service worker más predecibles.
- La búsqueda nativa ahora acota los arrendamientos de inventario amplio y admite de forma justa trabajo
  concurrente de find, glob y grep. La automatización de versiones reconstruye de forma incremental los recursos nativos
  y de voz modificados, verifica los sidecars empaquetados y reutiliza los artefactos de runtime
  de plataforma sin cambios.

## v0.9.156 - 2026-08-29

- La creación portable de Office gana renderizado de gráficos y métricas de texto, de modo que más
  trabajo de PPTX y XLSX se completa sin traspasarlo al host COM de Office.
- Los contratos de las herramientas Browser Use y Computer Use se revisan junto con el
  almacén de ajustes del escritorio, la validación IPC y el formato de herramientas de la transcripción.
- El desplazamiento virtual del escritorio ahora sigue los paquetes upstream, y el anclaje inferior
  de la transcripción se apoya en el propio aplazamiento de desplazamiento del núcleo.
- Los despliegues de desarrollo pueden ejecutarse desde una instantánea congelada del árbol de trabajo
  (`update:dev:snapshot`), lo que permite que una instalación tenga éxito mientras otras sesiones
  siguen editando el repositorio en lugar de fallar la comprobación de huella de entrada.

## v0.9.155 - 2026-08-29

- La importación de diapositivas PPTX, el reemplazo de imágenes y la creación de datos de tablas ahora se ejecutan en el
  motor portable, de modo que esas operaciones ya no requieren el host COM de Office.
- La creación en Office gana módulos portables de empaquetado, composición, estilo de hoja y
  formas de diapositiva tras el flujo existente de garantía y calidad.
- El seguimiento de Objetivo gana el manejo de recordatorios y extracción de texto para continuaciones,
  y el escritorio mantiene sincronizados los metadatos de sesión con un presupuesto de caché del renderer
  acotado para el estado de sesiones sin leer.

## v0.9.154 - 2026-08-29

- Las sesiones de Computer Use se recuperan en cada ruta de salida en lugar de depender de
  un temporizador sin referencia que un runtime que se marcha nunca dispara: el cierre del daemon y de los workers
  las libera, una sesión que se cierra libera la suya, los workers de host inactivos caducan
  con el mismo reloj que los claims de ventana que mantienen, y una conexión de cliente caída
  aborta la entrada en curso en lugar de dejar que maneje el escritorio hasta que
  expire el tiempo de espera del comando. El cliente también reintenta una vez contra un puente republicado, de modo que
  reiniciar la aplicación de escritorio ya no hace fallar de plano el siguiente comando.
- Una página de Browser Use bloqueada se recupera con el siguiente comando en lugar de hacerlo fallar.
  Las refs ligadas al documento muerto se descartan con él, de modo que la recuperación nunca puede
  devolver coordenadas de una página que ya no existe.
- La compactación que se ejecuta entre un prompt y la solicitud al proveedor ya no se cuelga
  cuando el runtime de memoria se detiene: la llamada de memoria recall-fasttrack está acotada para
  todos los llamantes, no solo para la ruta que casualmente tenía cableado un tiempo de espera.
- El analizador de entradas ocultas del Explorador de Windows divide la salida de attrib.exe con las reglas
  de ruta de Windows en cualquier host, y la sonda de capacidades del hook de commit ahora funciona con
  versiones de git que discrepan sobre si un nombre de hook no nativo necesita una opción.
- Deploy deja de reconstruir runtimes de plataforma idénticos byte a byte. Los fuentes de pruebas salen tanto
  del paquete publicado como de la clave de caché del runtime, de modo que un cambio solo de pruebas
  acierta en la caché del runtime preparado en lugar de pagar una reconstrucción de siete minutos en Windows.
  Las suites de escritorio se ejecutan como trabajos paralelos de la puerta, incluido un tramo de Windows que
  por fin ejercita Computer Use en la CI, y la suite de git de 240 segundos ya no
  forma parte de la ejecución local por defecto.

## v0.9.153 - 2026-08-28

- Computer Use en Windows ahora ejecuta un bucle de observación más pequeño al estilo CUA: se devuelven juntos por defecto
  una accesibilidad compacta y una captura de pantalla simple,
  el estado posterior a la acción se actualiza de inmediato, AX y el OCR alternativo comparten un único
  presupuesto estricto de elementos, las capturas inservibles en negro, blanco o discordantes nunca
  emiten un marco de coordenadas, las mutaciones invalidan los marcos de píxeles previos, un nuevo
  popup del mismo proceso se convierte en el destino determinista de verificación, los campos de texto de
  Electron propios de la aplicación usan inserción en segundo plano nativa del renderer, la recuperación nombra
  un siguiente peldaño de escalada, y las teclas peligrosas que terminan la sesión, las cargas de shell
  o los lanzamientos de shell/script-host se bloquean en el límite del host. Un panel de Windows de 23 escenarios ahora cubre
  las rutas nativas, Electron, Chrome, OCR coreano, pantalla secundaria, estado obsoleto, foco,
  popup, seguridad y limpieza.
- Las observaciones y los turnos de Computer Use son más rápidos sin debilitar el límite de
  entrada: instantáneas ligeras de transición/fotograma de Win32, captura exacta de ventana,
  accesibilidad acotada de Chromium moderno, sondeo adaptativo de lanzamiento, protecciones de recursos de captura
  y recuperación verificada de foco/cursor sustituyen a la enumeración completa repetida de aplicaciones
  y a las alternativas sin límite. La escritura literal dirigida a un elemento puede
  enfocar y escribir en una sola acción, y un OCR acotado puede incluirse en la captura
  obligatoria posterior a la acción. La matriz final de 23 escenarios × 10 de host de origen alcanzó
  230/230 aciertos semánticos y redujo la latencia p50/p95 de escenario de referencia en
  90.55 %/94.01 %; una matriz de estrés aparte de destinos densos/minimizados/obsoletos pasó
  40/40. Se eliminaron las 30 recapturas posteriores a la acción redundantes, y las llamadas bajaron
  un 36.84 % en los cinco flujos de acciones agrupables. El batching arbitrario de mutaciones
  sigue sin admitirse.
- Computer Use ahora expone un único contrato estricto de 15 acciones en lugar de 28
  acciones solapadas o un esquema plano de campos opcionales. Observación/búsqueda/zoom
  usan `capture`, el ciclo de vida de ventanas y portapapeles usa campos de operación, y un
  único objeto compartido `capture_after` configura la verificación automática. La guía
  alineada con la referencia exige destinos exactos recientes, prefiere elementos semánticos
  y mantiene Browser Use separado. El esquema final era de 2,644 tokens estimados
  antes de las extensiones de frontera; el contrato de frontera previo a la eliminación pasó
  36/36 escenarios de primera llamada del modelo. El contrato actual de despacho directo es
  de 3,210 tokens estimados y 14,485 bytes en el cable. `diagnose`, de solo lectura,
  informa de la disponibilidad de OCR/UIA de Windows sin píxeles de pantalla; `sequence` acotada
  se detiene ante un fallo o una transición de destino y devuelve un estado final nuevo;
  la cardinalidad estricta de llamadas impide mutaciones paralelas entre destinos, tanto
  en la guía del modelo como antes del despacho anticipado del runtime. Las llamadas
  `computer` adicionales del mismo turno no se ejecutan y reciben un error de recuperación con estado nuevo.
  La selección en lenguaje natural pasó 4/4 cadenas de foco seguras y 4/4 límites de transición.
  En 10 repeticiones, una continuación de dos acciones usó un 50 % menos de
  llamadas y capturas orientadas al modelo, con la latencia p50/p95 reducida 12.34 %/32.31 %.
  Se eliminaron los avisos de confirmación de Computer Use y de aprobación de transacciones de Office
  orientados al modelo; las acciones solicitadas por el usuario ahora se ejecutan directamente mientras
  los patrones de teclas, cargas y script-host bloqueados siguen siendo errores firmes.
  El uso medido del proveedor es de 5,150 tokens de entrada y 4,026 ms p50 por llamada
  al modelo. Un esquema posterior a la observación de 12 acciones redujo la entrada un 18.16 % con
  27/27 de precisión pero se rechazó porque los valores atípicos de latencia repetidos y los cambios de
  esquema a mitad de bucle romperían el contrato inmutable de caché de prefijo del proveedor.
  Las acciones semánticas con transiciones deterministas de ventana exacta ahora informan de
  verificación confirmada. No queda ninguna alternativa con la forma de llamada heredada. Tras un
  despliegue de desarrollo, la validación de la aplicación instalada confirmó que el
  `click(ref)` izquierdo usa activación semántica y que un lanzamiento por asociación nativa de archivos
  devuelve su destino seleccionado con estado nuevo; las marcas y coordenadas
  siguen siendo operaciones de puntero explícitas.
- Browser Use puede importar contraseñas, cookies e historial de Chromium, sugerir solo cuentas
  enmascaradas para el origen HTTPS actual y rellenar un formulario de inicio de sesión seleccionado
  dentro de un mundo CDP aislado sin exponer la contraseña almacenada al
  renderer, al agente, a los diagnósticos ni a los registros. Utilidades ahora usa por defecto la primera
  pestaña del lado derecho, migra la ubicación predeterminada antigua sin restablecer los diseños
  personalizados, e incluye el punto de entrada de Browser.
- FastDirect ahora toma huellas, prepara, respalda y restaura atómicamente los sidecars
  nativos del importador de navegador junto con `runtime.asar`, de modo que las actualizaciones
  incrementales de desarrollo no pueden dejar la aplicación instalada sin su importador.
- El uso de contexto de la sesión ahora registra una instantánea canónica posterior a la compactación que
  sobrevive a la persistencia y al reinicio hasta que el siguiente turno la invalida. El estado
  de Objetivo y la recuperación de compactación se mantienen coherentes entre servicios reiniciados
  en lugar de repintar un uso de tokens obsoleto o perder trabajo reanudable.
- La generación de Office ahora comparte un modelo de contenido semántico, comprobaciones de garantía
  estructurales y renderizadas, revisión de inyección de prompts, puertas de lista de verificación y un
  flujo de pulido en Word, Excel y PowerPoint. Los controles de página/vista de hojas de cálculo, la selección
  de capacidad de plantilla, la persistencia de datos de gráficos nativos y la verificación
  en vivo de guardar y reabrir refuerzan los documentos de calidad de versión.

## v0.9.152 - 2026-08-27

- El modo Objetivo ahora puede llevar un objetivo de larga duración a lo largo de varios turnos con condiciones
  de finalización duraderas, controles de pausa y reanudación, límites de tiempo, continuación
  automática, herramientas de gestión orientadas al modelo y una isla de
  estado de escritorio con alcance de sesión.
- Browser Use y Computer Use de Windows están disponibles como capacidades integradas
  opcionales. Browser Use puede inspeccionar y operar páginas dentro de la aplicación o en segundo plano,
  mientras que Computer Use combina UI Automation, capturas de pantalla, acciones de teclado, puntero,
  desplazamiento y ventana con entrada consciente del DPI y protecciones de seguridad.
- La recuperación del proveedor ahora conserva el orden original de razonamiento, texto y
  llamadas a herramientas en los streams de Anthropic, Gemini, OpenAI y compatibles, incluidos
  reintentos, turnos detenidos, sesiones guardadas, proyección remota y compactación.
- La compactación inicia una época nueva de caché de lectura tras cambiar la transcripción,
  y las sesiones existentes sincronizan las herramientas de runtime recién disponibles en los límites
  de turno en lugar de mantener un catálogo de herramientas obsoleto.
- La navegación de escritorio y móvil es más limpia y predecible: los reinicios
  móviles empiezan con una sola New task mientras las reconexiones conservan los paneles actuales,
  los gestos de deslizamiento entre paneles funcionan sobre contenido enriquecido y superposiciones, y las páginas laterales, extensiones,
  Markdown, etiquetas de estado y acciones finales comparten diseños
  adaptables más compactos.

## v0.9.151 - 2026-08-26

- Editar un enlace simbólico ahora cambia el archivo al que apunta en lugar de
  rechazarse: patch y edit siguen el enlace en todos los motores, escriben
  de forma atómica junto al destino real y dejan intacto el propio enlace.
- Las ejecuciones headless y de benchmark ya no dejan bases de datos temporales ni procesos
  atrás. Cada ejecución obtiene una raíz de runtime aislada, el cierre espera al daemon
  de sesión en lugar de informar de éxito antes que él, y los clústeres huérfanos se
  barren al salir.
- La compactación de conversaciones conserva todo lo que debe. La compactación automática, manual y
  borrada comparten una sola ruta, el resumen almacenado encabeza con el historial completo sin procesar
  detrás, y los turnos más recientes sobreviven literalmente en lugar de ser
  recortados por un límite de filas o de tamaño.
- La exploración lee el archivo original antes de decidir cómo analizarlo, contarlo o
  resumirlo, de modo que una suposición sobre el formato ya no determina la respuesta.
- Pulido del escritorio: las imágenes adjuntas se abren en el visor del sistema, las filas de cuota
  del panel de uso se leen en un orden natural, y los paneles de contexto y ruta pierden
  sus marcos y contornos de foco sobrantes.
- Los resultados de Terminal-Bench 2.1 se republican a partir de una ejecución `k=5` de las 89 tareas,
  con los artefactos de verificación sin procesar de cada ejecución publicada incluidos en el repositorio
  junto con el arnés y los scripts de métricas.

## v0.9.150 - 2026-08-25

- Los resultados de herramientas siguen siendo fáciles de recorrer y honestos sobre su tamaño: la salida de búsqueda y
  las lecturas de varios archivos se atienen a un presupuesto fijo en lugar de inundar una respuesta con
  miles de líneas, y una ruta que simplemente no existe —o un veredicto
  ordinario de estado del repositorio— vuelve como la respuesta en lugar de como un fallo
  que envía al asistente a la recuperación.
- Las sesiones ya no arrastran una huella de proveedor obsoleta tras un reinicio, y un
  mensaje nuevo despierta de inmediato un turno que espera una tarea en segundo plano, de modo que
  una respuesta llega en lugar de quedarse detrás de la espera.
- La selección de texto del terminal se recupera de un arrastre cuyo botón se soltó
  fuera de la ventana, y una selección arrastrada más allá del borde superior o inferior
  sigue el comportamiento normal de inicio y fin de línea en lugar de congelarse en la
  última columna que mantenía el puntero.
- El dictado por voz pide confirmación antes de instalar su runtime, las tarjetas de
  herramientas y los marcos de diff se alinean con el tema compartido, y se actualizan diez idiomas
  de la interfaz.

## v0.9.149 - 2026-08-24

- Las sesiones de OpenAI OAuth ahora hablan por defecto la forma de protocolo del cliente de referencia:
  identidad estable de instalación e hilo, la forma de solicitud más ligera en los modelos
  actuales y un manejo correcto para el proveedor de un socket que alcanza su límite de vida
  a mitad de sesión.
- El inicio de sesión reserva su conexión precalentada para el primer turno solo
  cuando el prompt que calentó sigue coincidiendo, de modo que un turno cuyo entorno o superficie de
  herramientas cambió empieza limpio en lugar de reenviar toda la solicitud.
- Los listados de directorios devuelven una primera página dimensionada para recorrerla en lugar de un volcado,
  y las consultas de estructura de código obtienen cuerpos completos de símbolos solo cuando se necesita
  la implementación exacta.

## v0.9.148 - 2026-08-24

- Las conversaciones de escritorio y móvil conservan con más fiabilidad borradores, historial, comportamiento de seguimiento,
  gestos de panel y estado remoto, a la vez que reducen la transferencia del relé y la sobrecarga
  de despliegue del renderer.
- Las sesiones de agentes recuperan con más coherencia streams de proveedor, compactación, estado de workers y resultados
  de herramientas, con resultados de conflictos de Git y de entorno más claros y una telemetría
  de búsqueda más precisa.
- La entrada de voz gana una ruta de publicación de runtime multiplataforma verificada, mientras
  que la recuperación de memoria, el manejo de procesos nativos y la preparación del runtime
  empaquetado se refuerzan.
- La automatización de versiones, el despliegue FastDirect y los informes de benchmark ahora reutilizan
  artefactos sin cambios y comparan llamadas al modelo, costo y contexto final con
  una contabilidad correcta por proveedor.

## v0.9.147 - 2026-08-21

- Las sesiones largas de OpenAI ahora mantienen intactos su cadena de respuestas y el anclaje de estado de turno
  a través de reconexiones, reordenación de elementos y compactación, de modo que la caché de prefijo del
  proveedor sobrevive a una sesión en lugar de reiniciarse a mitad de tarea.
- El inicio de sesión precalienta el prefijo del proveedor y separa los detalles del entorno
  del prefijo de instrucciones compartido, reduciendo los arranques en frío y la subida repetida
  de contexto idéntico.
- Las reglas de uso de herramientas se leen más cortas con las mismas garantías: las cláusulas de enrutamiento ahora
  desaparecen con las herramientas que nombran, y los resultados de shell se clasifican por el
  ejecutor que los produjo.
- Las tarjetas de herramientas del escritorio y los resúmenes de resultados están localizados, y el indicador de contexto
  informa de la estimación posterior a la compactación en lugar del prefijo descartado.
- Las ejecuciones de benchmark ganan preajustes de ruta rápida y un adaptador de referencia de grok CLI, de modo que
  los números de referencia proceden de los mismos contenedores y verificador.

## v0.9.146 - 2026-08-21

- Las conversaciones web móviles ahora mantienen estables el desplazamiento táctil, la medición de
  Markdown en streaming, los deslizamientos de pestañas, los controles compactos del compositor y las superposiciones adaptables
  ante gestos nativos, rotación y diseños de pantalla pequeña.
- Las sesiones pueden llevar una conversación completa al modelo seleccionado en ese momento
  cuando cabe en el límite de contexto de ese modelo, mientras que el uso de contexto y los detalles de
  ruta heredados siguen siendo explícitos.
- Los grupos de herramientas de la transcripción conservan sus llamadas, argumentos, salidas y
  estado de finalización originales para una inspección detallada, con vistas previas de imágenes localizadas y
  una presentación de la actividad más clara.

## v0.9.145 - 2026-08-21

- Las sesiones web móviles ahora mantienen estables la escala nativa del viewport, la recuperación de la vinculación,
  la proyección del estado remoto y el desplazamiento de la transcripción ante gestos táctiles,
  mediciones de filas en streaming, restauraciones de la aplicación y conexiones lentas.
- Los paneles de escritorio, las actualizaciones de control de código fuente, la actividad de herramientas, las superficies de comandos y
  el estado de sesión se recuperan con más coherencia conservando los diseños adaptables
  y una información de carga o interrupción más clara.
- El enrutamiento de herramientas del agente ahora aplica protecciones de argumentos más estrictas, política de mutación de Git,
  manejo de prefijos de proveedor, proyección de evidencia y recuperación de salida de shell
  en el runtime compartido y la TUI.
- Las herramientas de versiones, benchmark, localización y diagnóstico ahora validan sus
  contratos con una cobertura de regresión más amplia e informes de runtime más compactos.

## v0.9.144 - 2026-08-21

- La interacción de escritorio ahora sigue con más fiabilidad el foco del teclado y del puntero,
  mejora los deslizamientos de panel móviles y la presentación de transcripción/estado, e informa del
  estado de las tareas de shell en segundo plano con una recuperación más segura.
- Los paneles de diff de Git muestran de inmediato su propio estado de carga, fusionan
  actualizaciones superpuestas y renderizan el texto del repositorio sin invocar los comandos
  externos de diff o textconv configurados.
- Solo es ahora el workflow predeterminado, las reglas de uso de herramientas conservan la evidencia mientras
  agrupan el trabajo con más rigor, y las ventanas acotadas de read/grep reducen el contexto innecesario
  sin ocultar la paginación.

## v0.9.143 - 2026-08-20

- La ejecución de sesiones ahora comparte un único worker de runtime supervisado en lugar de un pool de
  fragmentos de proceso. Los agentes en segundo plano permanecen en el proceso, las esperas del proveedor ceden
  su ranura local de admisión de CPU, y los límites de arranque de toda la máquina y la
  recuperación de salud del runtime siguen aplicándose.
- Las aprobaciones de dispositivos remotos aparecen solo mientras Configuración → Conexión está abierto,
  recuperan las solicitudes pendientes cuando ese panel se abre, y terminan solo después de que el
  navegador demuestra su conexión E2EE autenticada.

## v0.9.142 - 2026-08-20

- El empaquetado de escritorio para Linux valida la arquitectura de destino en el directorio de
  prebuild de ABI que `node-pty` realmente carga, mientras que los paquetes compilados de Windows y
  macOS mantienen su ruta de validación `build/Release`.

- Las aplicaciones web instaladas reanudan una aprobación de escritorio pendiente a través de recargas, mientras que
  el escritorio reemplaza los avisos obsoletos, los caduca con la solicitud del relé y
  acepta cada decisión solo después de que el servicio la confirma.
- FastDirect reutiliza destinos de compilación recientes, una caché persistente de renderer de producción,
  salida de runtime preparada y una plantilla de shell ASAR extraída. Los despliegues
  en vivo del relé toman huellas de forma independiente de los cambios de renderer/servidor y suben
  solo deltas de renderer verificados antes del intercambio atómico en el VPS.
- El código en línea sigue la fuente y el tamaño de la prosa circundante, dejando el color como
  su única distinción en línea, mientras que el código en bloques sigue siendo monoespaciado.

## v0.9.141 - 2026-08-20

- La creación de tareas de escritorio funciona con Electron 41 y Node 24: el enrutador
  de fragmentos de agente ahora copia las exportaciones ESM inmutables del gestor de sesiones a una
  fachada escribible antes de instalar sus anulaciones de sesión remota.

## v0.9.140 - 2026-08-20

- Los borrados de Studio surten efecto con el primer clic: una ejecución terminada libera su
  hueco de la cuadrícula en cuanto se indexa su recurso, de modo que borrar ese recurso ya no
  resucita el hueco como un mosaico fantasma "generating". La galería ya no está
  limitada a 2,000 entradas —un recurso sale del almacén solo mediante un borrado
  explícito— y una ejecución que falla, empieza sin un trabajo o pierde su instantánea
  de runtime ahora lo informa en lugar de girar en silencio.
- El selector de pestañas móvil se lee como una cuadrícula de tarjetas y gana un campo de filtro solo
  cuando la lista es lo bastante larga como para necesitarlo, mientras que el cromo del teléfono replantea
  los discos del compositor, la isla de estado y las hojas de paneles con proporciones táctiles
  y acerca al alcance los controles que solo aparecían al pasar el cursor.
- Una aplicación web instalada puede vincularse sola: abre una URL de entrada enrutada por dispositivo,
  pide aprobación a ese escritorio mediante un código de dos dígitos mostrado en ambas
  pantallas, y recibe el material de vinculación sellado con su propia clave desechable.
  Los navegadores vinculados ahora registran qué carriles push leen, de modo que un teléfono
  conectado ya no paga por el tráfico de terminal, editor y archivos que nunca muestra.
- El servidor de búsqueda de code-graph atiende a clientes de tubería compartida con colas de
  respuesta por conexión e ids de solicitud con alcance de cliente, y sale por sí solo tras una
  ventana de inactividad para que un propietario terminado a la fuerza deje de dejar servidores calientes atrás.
- Las llamadas a herramientas sobreviven al ruido de argumentos del proveedor: una ruta base opcional omitida
  se resuelve en el Proyecto actual en lugar de hacer fallar la llamada, los argumentos de las tareas
  se acotan a la acción elegida, y la salida de git conserva su último fotograma de progreso
  y su línea fatal final en lugar de enterrar el motivo bajo fotogramas
  de redibujado.
- El renderer carga un catálogo de idioma de la interfaz en lugar de once, fija el
  idioma antes de que se evalúe el primer módulo de la aplicación y precarga un fragmento
  de superficie al seleccionar; /inherit lleva una conversación existente a una nueva
  sesión en la ruta seleccionada actualmente.
- El crédito de terceros lo llevan solo LICENSES y NOTICE.

## v0.9.139 - 2026-08-20

- Antigravity OAuth llega como proveedor: un único inicio de sesión de Google expone Gemini 3.x
  y Claude a través de la pasarela Cloud Code Assist, con inicio de sesión, renovación de tokens
  y conmutación de endpoints siguiendo la forma de proveedor OAuth existente.
- Los agentes ahora tienen exactamente dos estados, un modelo fijado o desactivado, y Web Search
  resuelve el Modelo principal cuando su ruta se deja sin establecer.
- Los navegadores vinculados llegan a la superficie de operación del escritorio —instrucciones del proyecto,
  exploración de carpetas y ubicaciones, y el contrato de git— mediante un módulo compartido
  de validación de argumentos, mientras que el estado de sesión del relé viaja como deltas compactos
  con alcance de cliente dentro de tramas E2EE binarias.
- La aplicación web ahora distribuye recursos brotli y gzip precomprimidos, retiene los
  calentamientos y fuentes en segundo plano en conexiones con límite de datos o lentas, redimensiona los adjuntos
  de imagen y el audio de dictado antes de subirlos, elimina el desenfoque en vivo de la isla
  de estado fijada en teléfonos, y pinta el acento de marca en azul Google.
- La preparación del runtime de Windows y el empaquetado de asar sobreviven a los scripts de ciclo de vida del repositorio y
  a bloqueos transitorios de archivos del antivirus, y la línea de estado de la TUI calcula su
  recuento de shells en ejecución directamente en la ruta instantánea.

## v0.9.138 - 2026-08-19

- Las sesiones web remotas ahora usan suscripciones con alcance de cliente, tramas E2EE binarias,
  deltas compactos de estado/catálogo, agrupación de terminal y sondas de latencia de pintado,
  reduciendo el volumen de transferencia y conservando la recuperación en vivo en conexiones lentas.
- El desplazamiento de la transcripción web y la entrada del compositor permanecen visualmente estables durante
  instantáneas remotas concurrentes, cambios de sesión y renderizado móvil.
- El contexto de runtime, la recuperación de solicitudes al proveedor, las notificaciones de tareas en segundo plano
  y la restauración de finalizaciones se refuerzan en sesiones de larga duración.

## v0.9.137 - 2026-08-19

- La recuperación de reconexión remota ahora actualiza los catálogos de sesión y los carriles de
  transcripción montados, y el control de actualización encabeza el grupo de botones de la barra de título.

## v0.9.136 - 2026-08-19

- Se elimina la infraestructura retirada de mensajería Discord/Telegram y de sesiones de canal,
  mientras las barras del sistema móvil permanecen consistentemente negras.

## v0.9.135 - 2026-08-18

- El escritorio ahora conserva los diseños de paneles, el estado de la barra lateral, la geometría de los paneles y los
  borradores del compositor a través de recargas y reinicios de FastDirect, con una cobertura de
  regresión del renderer ampliada.
- La ejecución de shell ahora refuerza el borrado del entorno, la espera en caliente, la recuperación de finalización
  en segundo plano, el manejo de procesos nativos y el enrutamiento de herramientas en
  sesiones interactivas y headless.
- Las versiones de Linux de native spawn se enlazan estáticamente, la búsqueda en grafo y los informes
  de recall se refuerzan, y el enrutamiento de Terminal Bench y las herramientas de informes se
  actualizan.

## v0.9.134 - 2026-08-17

- El escritorio ahora incluye la marca de identidad seleccionada, un editor unificado de rutas de modelo con
  parámetros de modelo y orden de lista persistido, y desempaqueta node-pty junto al
  daemon empaquetado.
- La compactación de sesiones queda fijada por propietario: las sesiones de agentes siguen siendo semánticas,
  las sesiones de usuario usan recall-fasttrack. Configuración ya no lista Core memories
  (viven en el proyecto), y el inventario de aceptación de Windows coincide.

- Las integraciones de proveedores y herramientas ahora incluyen el ciclo de vida de OAuth y la recuperación de tokens
  en Anthropic, Cursor, Grok y OpenAI, normalización de esquemas de herramientas específica de Grok
  y una expansión descompuesta de rutas/patrones de search y grep.
- La orquestación de sesiones y los flujos de la TUI ahora aplican el alcance por sesión propietaria,
  conservan las tarjetas de traspaso completado y de finalización en segundo plano a través de restauraciones,
  retienen los prompts en cola externalizados y clasifican los resultados entre fallos de comandos,
  errores de herramientas y fallos benignos.
- La navegación del espacio de trabajo de escritorio ahora conserva los títulos de sesión de los paneles durante las interacciones
  de arrastre, añade reintentos de restauración del espacio de trabajo en arranque en frío que evitan
  pestañas perdidas, y actualiza los paneles de incorporación y de configuración de capacidades.

## v0.9.133 - 2026-08-16

- La proyección de evidencia solo del proveedor ahora asigna alias a las rutas de archivo tipadas repetidas
  dentro de épocas de mutación, conservando los sobres exactos de herramientas y las rutas reconstruibles
  a la vez que reduce el contexto acumulado en sesiones largas.
- La ejecución de Git ahora comparte una política de mutación entre la orquestación y la
  proyección de evidencia, serializa las escrituras de todo el repositorio frente a las ediciones de archivos,
  usa procesos nativos propiedad del árbol y hace abortables los bloqueos en cola.

## v0.9.132 - 2026-08-16

- La ejecución de herramientas ahora expone el estado de salida completo de shell, añade una superficie
  dedicada de Git, refuerza la creación atómica de parches y los diagnósticos, y mejora
  la integridad de search, list, code-graph y del grafo nativo bajo carga concurrente.
- La compactación de sesiones, la recuperación de proveedor/imagen, el seguimiento de evidencia, la salud de fragmentos
  y la limpieza del runtime de Lead ahora conservan el estado ante fallos sin enmascarar
  workers degradados ni disparar trabajo de alternativa innecesario.
- El enrutamiento de escritorio, la actividad de agentes, el estado de paneles restaurado y el renderizado de
  Markdown en streaming ahora siguen siendo ágiles y visualmente coherentes en
  conversaciones en vivo y reanudadas.

## v0.9.131 - 2026-08-14

- Las puertas de versión ahora se ejecutan automáticamente con selección incremental de rutas, los runtimes
  de plataforma de escritorio se preparan antes del empaquetado, las compilaciones del grafo nativo usan un
  perfil reproducible más rápido, y el despliegue web/relé de producción incluye
  reversión atómica y verificación de hash y estado.
- Los carriles de versión de escritorio ahora empaquetan en cuanto su runtime correspondiente está listo,
  las cachés del compilador del grafo permanecen aisladas entre compilaciones de reproducibilidad, las instalaciones
  del relé se fijan por lockfile, y el tiempo de la versión avisa ante regresiones del 10 %.
- La limpieza de agentes ya no confunde las proyecciones del pool de Lead con workers hijos, de modo que
  desechar otro runtime no puede cerrar la conversación de escritorio activa ni
  descartar un mensaje de seguimiento aceptado.

## v0.9.130 - 2026-08-14

- La recuperación del proveedor y de la sesión ahora clasifica los fallos transitorios de stream
  de forma coherente, reintenta los turnos con imagen rechazada sin perder la intención del usuario y
  conserva el estado de interrupción, resumen y resultado terminal en los transportes de Gemini
  y OpenAI.
- Los fallos de herramientas se persisten sin contaminación de trazas de pruebas, la política de shell evita
  falsos positivos de scripts entrecomillados, y las rutas nativas de search/read/list/stat comparten trabajo
  cancelable conservando la invalidación fresca del observador y el comportamiento exacto de
  grep/glob por archivo bajo carga.
- Studio de escritorio, el uso, la actividad de agentes, el diseño de paneles, la localización y la presentación de las
  etiquetas de workers ahora se mantienen alineados entre sesiones restauradas y en vivo.

## v0.9.129 - 2026-08-14

- Headless exec ahora ejecuta por defecto una superficie solo de verdad: las herramientas de búsqueda web y
  memoria permanecen desactivadas salvo que --web-search / --memory las reactiven, los
  procesos hijos de shell heredan un proxy forzado sin salida (el loopback sigue
  accesible), y la línea de entorno de la sesión indica network=offline para que los
  modelos nunca intenten acceder a la web.

## v0.9.128 - 2026-08-14

- Las herramientas de exploración ahora terminan en la ronda de búsqueda: grep gasta su presupuesto
  de salida en bloques de código ordenados (primero las coincidencias de ramas raras), find descarta
  resultados difusos que son solo ruido, y los esquemas de símbolos de code_graph filtran antes de
  limitar y respetan las solicitudes de cuerpo.
- La guía de agentes agrupa una llamada mejor enrutada por incógnita en lugar de una
  expansión especulativa de varias herramientas, reduciendo el uso de tokens de benchmark en un tercio sin
  cambio en la tasa de aciertos.
- Refuerzo de la recuperación de sesiones y la resiliencia del runtime en la búsqueda nativa,
  el contrato de shell y las herramientas read/list.

## v0.9.127 - 2026-08-14

- Los binarios nativos ahora tienen un único hogar canónico en GitHub Releases: npm distribuye
  solo la CLI, mientras que las ejecuciones de la CLI verifican y cachean recursos bajo demanda y las
  compilaciones de escritorio incorporan los mismos recursos de plataforma verificados.

## v0.9.126 - 2026-08-14

- La búsqueda nativa ahora maneja el contrato interno completo de grep/find, conserva
  los errores de recuperación de regex y solapa el calentamiento de búsqueda y code-graph del primer turno.

## v0.9.125 - 2026-08-13

- La ejecución de shell y de tareas en segundo plano ahora usa un único gestor de procesos nativo con hash fijado
  en Windows, Linux y macOS, sin alternativas de entorno, compilación local,
  registro de archivos, shell en espera ni procesos de Node.
- Las rutas nativas de search, patch, download, media, recall, webhook y sesión ahora
  aplican recursos acotados, una propiedad más estricta y comprobaciones reforzadas de transporte y
  cadena de suministro de versiones.
- La extracción del runtime de memoria ahora acepta enlaces verificados dentro del archivo y sigue
  rechazando el recorrido de rutas, enlaces externos y entradas tar especiales.
- El proyecto de escritorio, el terminal, la actualización, la vinculación remota, el relé y el comportamiento de paneles
  ahora incluyen las correcciones consolidadas de seguridad, recuperación y diseño adaptable.

## v0.9.124 - 2026-08-12

- La actividad de agentes del escritorio ahora agrupa cada sesión activa independientemente de la
  pestaña con foco, mientras los paneles de sesión restaurados se precalientan correctamente y las sesiones
  existentes aceptan entrada de seguimiento sin esperar a la confirmación del host.
- El transporte de sesiones entre escritorio y daemon ahora sobrevive a carreras de arranque, sesiones de
  control obsoletas, pérdidas transitorias de socket y recuperación de streams en el sitio, a la vez que
  mantiene la propiedad remota global ante cambios de foco de sesión.
- Las preferencias de commit de Git ahora separan el ejemplo visible de las instrucciones
  de IA, serializan los guardados superpuestos y validan y luego corrigen la salida de
  Conventional Commit antes de aceptarla.
- La memoria central ahora refleja el contexto curado y generado en un archivo atómico
  protegido por revisión, de modo que las sesiones puedan cargar memoria con alcance sin arrancar en frío
  el runtime de memoria, y las mutaciones actualizan el reflejo.
- El anclaje de la transcripción de la TUI y el manejo de la selección con Escape evitan saltos visuales y
  restauraciones accidentales de la cola, mientras que la alternativa por rechazo de Terminal-Bench sigue
  el motivo de terminación del runtime incluso tras narración en streaming.

## v0.9.123 - 2026-08-12

- La configuración de proveedores del escritorio ahora recupera sesiones de control obsoletas sin exponer
  fallos de transporte sin procesar, y el historial de prompts solo se activa desde un borrador vacío.
- La búsqueda de rutas evita barridos completos del árbol en frío, fusiona los precalentamientos del observador y
  ajusta los plazos de búsqueda nativa, la concurrencia masiva y las instantáneas de procesos.
- La guía de tiempo de espera del shell asíncrono ahora distingue el trabajo ilimitado en segundo plano de
  los plazos de terminación explícitos.

## v0.9.122 - 2026-08-11

- Las reglas de enrutamiento de herramientas ahora centralizan las convenciones de rutas, eliminan la guía de
  batching duplicada y exigen una inspección de solo lectura únicamente cuando la evidencia corre riesgo.
- La comprobación previa de benchmark de Anthropic ahora resuelve correctamente las importaciones del proveedor desde
  instantáneas temporales aisladas del arnés.

## v0.9.121 - 2026-08-11

- Las reglas de ejecución de herramientas y los diagnósticos de shell ahora distinguen fallos de ruta
  concluyentes, confían en sobres verificados, mantienen las comprobaciones de valores del mismo turno y exponen
  los hechos de comando no encontrado desde stderr.
- La virtualización de la transcripción del escritorio ahora fija los extremos de selección nativa de texto
  durante el autodesplazamiento al arrastrar, mientras los lanzadores de utilidades alinean su icono y texto en
  filas del tamaño del contenido.

## v0.9.120 - 2026-08-11

- Las tareas de shell en segundo plano ahora conservan su sesión propietaria y su daemon tras desvincularse
  todas las vistas, de modo que el desalojo por inactividad no pueda cancelar la tarea antes de que se
  entregue su finalización.

## v0.9.119 - 2026-08-11

- Las compilaciones de reproducibilidad de Native Graph y Token ahora se ejecutan en runners independientes
  en paralelo, mientras las subidas de DMG y ZIP de macOS Intel se solapan y abandonan
  rápidamente las transferencias detenidas.
- La navegación de proyectos del escritorio, las superficies de utilidades, el foco de la transcripción y el comportamiento de
  virtualización incluida se refinan junto con estilos de ejecución de herramientas más ajustados
  y la reutilización de procesos del sistema de archivos.
- El manejo de adjuntos de Discord y Telegram conserva la entrega de medios acotada
  y valida directamente el comportamiento de subida de Telegram.

## v0.9.118 - 2026-08-11

- El escritorio consolida Agentes, Buscar y Control de código fuente en el dock de utilidades,
  mantiene Utilidades seleccionado al lanzar herramientas, y alinea el tratamiento de advertencias frente a
  fallos en las tarjetas de herramientas restauradas y en vivo.
- El listado de archivos y la búsqueda nativa ahora fusionan la enumeración concurrente, admiten
  solicitudes persistentes cancelables e instantáneas de procesos, y conservan el comportamiento
  de alternativa acotado bajo una fuerte dispersión del sistema de archivos.
- El batching de code-graph, la reutilización de PowerShell en espera, el seguimiento del árbol de procesos de shell
  y la invalidación de cachés se refuerzan frente al trabajo concurrente y el estado obsoleto.

## v0.9.117 - 2026-08-11

- El envío de prompts en el escritorio ahora admite poner en cola de inmediato con Enter y la restauración
  precisa con Esc del texto y los adjuntos pendientes, mientras el desplazamiento de la transcripción
  aplaza las correcciones del virtualizador durante el movimiento activo del lector.
- Utilidades del escritorio ahora presenta lanzadores directos de Studio, Terminal y Explorador
  con descripciones localizadas, mientras el carril de actividad usa la identidad creativa de
  Utilidades y una presentación de uso renovada.
- Se eliminan las acciones de canal obsoletas orientadas al modelo y su infraestructura de
  despacho de proveedor, para que el catálogo de herramientas anunciado coincida con la superficie del runtime.
- La guía de ejecución de herramientas ajusta la evidencia agrupada y la verificación en el mismo turno,
  mientras las ráfagas concurrentes de sistema de archivos, grafo, patch y shell ganan un manejo acotado
  de threadpool, carriles de arranque y presión de alcanzabilidad.

## v0.9.116 - 2026-08-11

- El análisis de rondas H5 de Terminal-Bench añade trazas de tareas recompensadas y recuentos
  agregados de rondas para la comparación final de esfuerzo alto.

## v0.9.115 - 2026-08-11

- El análisis de rondas H4 de Terminal-Bench registra sondeos de tareas de esfuerzo alto exitosos
  y su cadencia de recuperación, parche y verificación.
- La guía de ejecución de herramientas ahora trata los hechos de la tarea y las comprobaciones demostradas como estado
  conocido duradero y mantiene la verificación del parche en el mismo turno de ejecución.

## v0.9.114 - 2026-08-11

- Las identidades de herramientas adivinadas ahora se verifican antes de las llamadas dependientes, con un análisis
  de rondas H3 de Terminal-Bench que registra los patrones de recuperación resultantes.

## v0.9.113 - 2026-08-11

- La guía de herramientas ahora agrupa muestras de evidencia distintas y evita la activación redundante de
  herramientas diferidas o de proyectos, con un análisis de rondas de Terminal-Bench
  que captura los patrones restantes de sondeo en serie.

## v0.9.112 - 2026-08-11

- Las superficies de utilidades, actividad, transcripción, ajustes y repositorio del escritorio se
  simplifican en torno a una configuración de funciones enfocada y regresiones compactas.
- La recuperación del proveedor, los diagnósticos de shell/list y la verificación de versiones se
  consolidan en suites más pequeñas y críticas para la publicación sin debilitar sus
  contratos de transporte, recursos o empaquetado.

## v0.9.111 - 2026-08-11

- La navegación por el repositorio ahora usa la superficie directa de herramientas integradas sin un
  agente explorador separado, reduciendo la sobrecarga de enrutamiento y la configuración heredada.
- Las decisiones de reintento de WebSocket de OpenAI conservan los errores actuales de autenticación, limitación y
  cancelación, mientras se refuerzan la recuperación del transporte de sesiones y la deduplicación
  de finalizaciones.
- El batching de herramientas, la dispersión del grafo, los informes de progreso y el comportamiento de la transcripción,
  los ajustes y el dock de utilidades del escritorio se simplifican con regresiones específicas.
- Los perfiles de Terminal-Bench 2.1, las ejecuciones reanudables, las instantáneas inmutables del arnés y
  la contabilidad de costos se ajustan para comparaciones nativas reproducibles.

## v0.9.110 - 2026-08-11

- Los transportes de proveedor ahora acotan los bloqueos sin streaming de Anthropic, distinguen
  los fallos de transporte reintentables de los rechazos del modelo, conservan la continuidad de
  razonamiento de OpenAI al recuperarse y precalientan sesiones WebSocket compatibles.
- Las herramientas patch, list y shell resuelven en una sola llamada discrepancias únicas de ruta o contexto
  conservando las salvaguardas contra ambigüedad, enlaces simbólicos y comandos destructivos.
- La finalización de títulos de sesión y el manejo de la alternativa de código fuente Markdown son más
  resistentes, con regresiones específicas de proveedor, renderer, herramientas y enrutamiento.
- Se amplían los diagnósticos de Terminal-Bench 2.1, las líneas base nativas justas, la contabilidad de uso y
  los experimentos reproducibles de reproducción de razonamiento.

## v0.9.109 - 2026-08-10

- Los comandos de shell que terminan con una salida distinta de cero se tratan como resultados de comando
  en lugar de fallos de herramienta, con un estado coherente en el runtime y la TUI.
- El enrutamiento de herramientas, los límites del explorador, los contratos de estilo de salida y sus suites de
  regresión se ajustan para evitar trabajo redundante conservando informes concisos de cara al
  usuario.
- Las raíces de parche compactas ahora establecen tanto el límite de escritura como el marco de coordenadas
  de rutas relativas, incluida una guía de recuperación más clara.

## v0.9.108 - 2026-08-10

- El análisis de parches compactos acepta envoltorios Begin/End heredados alrededor de las
  secciones compactas dejando intacta la entrada canónica V4A.

## v0.9.107 - 2026-08-10

- Las sesiones de automatización no interactiva y de benchmark usan explícitamente un contexto de
  aprobación implícita, mientras los workflows interactivos mantienen su puerta de aprobación del usuario.

## v0.9.106 - 2026-08-10

- Los clientes MCP, el descubrimiento de herramientas, las instrucciones, la ejecución, la actualización diferida y
  el cierre se aíslan por ámbito de runtime para que servidores con el mismo nombre no puedan filtrarse
  entre sesiones concurrentes ni agentes independientes.

## v0.9.105 - 2026-08-10

- El acceso remoto es solo de aplicación web: el paquete Capacitor/Android retirado,
  las rutas de descarga de APK, los hooks de shell nativo y el cableado de versión de la versión
  móvil se eliminan, mientras el despliegue del relé gana un paso explícito de preparación del renderer.
- Las llamadas a herramientas ahora normalizan las entradas del proyecto actual a rutas relativas compactas,
  rechazan de forma coherente los ámbitos discordantes o redundantes y conservan la paridad
  entre los contratos de shell, patch, graph, explore y herramientas integradas.
- El informe de contexto separa el uso visible para el proveedor de la presión de compactación
  y la reserva configurada, mientras el pensamiento adaptativo de Anthropic deja su modo de
  visualización a la API salvo que un operador lo anule explícitamente.
- Los borradores de nuevas tareas conservan su propia pestaña de proyecto al seleccionar o registrar un
  proyecto, y los cambios correctos de Fast de la sesión inicializan el siguiente borrador coincidente
  sin reemplazar una elección de modelo distinta.

## v0.9.104 - 2026-08-09

- El enrutamiento de herramientas ahora localiza una vez las coordenadas desconocidas del repositorio, asigna cada
  faceta de evidencia a una herramienta dedicada, agrupa solo llamadas independientes y
  mantiene las ediciones de texto y la verificación tras la barrera de ejecución de patch.
- La inspección de directorios expone archivos de punto y metadatos de archivos sin exploración
  por Shell, mientras los workflows sin delegación omiten el brief de Lead sin uso y
  usan una superficie de herramientas más pequeña y alineada con las capacidades.

## v0.9.103 - 2026-08-08

- Las superficies de navegación, compositor, Studio, ajustes y transcripción del escritorio ahora
  comparten un diseño adaptable más ajustado, con un seguimiento de desplazamiento virtual más sólido, manejo
  de archivos locales y una cobertura de regresión DOM ampliada.
- El renderer remoto se distribuye como una aplicación web instalable con manifiesto estable,
  icono y un service worker solo de red, mientras el relé sirve esos recursos
  con los tipos de contenido requeridos de manifiesto y service worker.
- La ejecución Solo ya no lleva definiciones de agentes obsoletas de depurador, tarea del programador o
  manejador de webhooks y elimina su protocolo de enrutamiento/caché obsoleto, manteniendo los servicios
  integrados separados de los agentes personalizados editables.
- La generación de imágenes de Codex alojado selecciona explícitamente la herramienta de imagen para los modelos
  compatibles, con cobertura específica del cuerpo de la solicitud.

## v0.9.102 - 2026-08-08

- Subida de versión de mantenimiento; sin cambios funcionales respecto a v0.9.101.

## v0.9.101 - 2026-08-08

- Escape ahora recupera en el compositor los mensajes en cola aún sin procesar
  antes que cualquier otra cosa —primero el orden de la cola—, de modo que un Esc a mitad de turno edita
  el seguimiento en espera en lugar de interrumpir el turno; una segunda pulsación sigue
  cancelando.
- Los workflows son definiciones puras de estilo de trabajo: los paquetes ya no llevan una lista de
  agentes. Todo agente definido (integrado y personalizado) está disponible para cualquier
  workflow que delegue, Solo sigue sin delegación mediante `delegation: none`, y
  borrar un agente personalizado lo elimina de todas las superficies a la vez, incluido
  el lanzamiento por nombre.
- Configuración → General ganó interruptores independientes de Web search, Explorer y Memoria;
  Memoria ahora controla las herramientas de memoria/recall más la inyección de memoria central,
  mientras que los ciclos de memoria en segundo plano pasaron a Contexto como su propio
  interruptor.
- Las ejecuciones de roles headless y las sesiones de benchmark empiezan con explorer, búsqueda web y
  memoria desactivados (superficie clásica) y se reactivan por ejecución mediante opciones o
  variables MIXDOG_FEATURE_*.
- La política de herramientas compartida elimina la ronda obligatoria de verificación posterior a la edición,
  toma la evidencia suficiente más barata en cada consulta y define explore como una
  búsqueda de código simple sobre árboles de fuentes y archivos con un destino concreto por
  consulta.

## v0.9.100 - 2026-08-07

- El estilo del comando de contexto ya no depende de abrir Configuración primero ni
  choca con la clase de contexto global de Monaco, y la reconexión de la transcripción ya
  no revierte un pequeño movimiento de rueda del lector.
- Los empaquetadores de escritorio ahora restauran las descargas de npm con una clave de caché solo de dependencias,
  de modo que los sellos de versión no arranquen en frío cada instalación de plataforma.
- Los borradores ocultos se tratan como trabajo reanudable en lugar de versiones publicadas,
  evitando que las versiones fallidas consuman una versión de parche adicional.

## v0.9.99 - 2026-08-07

- La tipografía de la transcripción del escritorio ahora separa contenido, estado operativo y
  metadatos en una jerarquía más estable, mientras Fast usa un icono compacto con estado.
- La recuperación del explorador ahora expande una vez cada faceta de localizador concreta, conserva
  literalmente las rutas devueltas y detiene la recuperación acotada en lugar de devolver un
  anclaje débil o reconstruido.
- Las lecturas síncronas del catálogo de modelos ya no lanzan una solicitud de red global implícita.
  El calentamiento de sesión sigue siendo el único responsable de la E/S del catálogo remoto, de modo que los
  transportes inyectados por el proveedor siguen siendo herméticos en una instalación en frío.
- El carril de versión aislado ahora prepara explícitamente un único runtime verificado de code-graph nativo
  en lugar de depender de un binario ambiente dejado por un trabajo anterior.
- Los recursos de versión de macOS Intel usan subidas HTTP/1.1 acotadas, archivo por archivo, con
  comprobaciones de finalización remotas y reintentos, evitando que una transferencia de CLI detenida
  mantenga retenida indefinidamente toda la versión.
- La recuperación de versiones no publicadas de la misma versión ahora integra sus notas acumuladas
  en esa versión antes de publicar en lugar de dejar trabajo ya distribuido marcado
  como Unreleased.

## v0.9.98 - 2026-08-07

- La vinculación del navegador remoto ahora establece un canal cifrado de extremo a extremo autenticado
  antes de que cualquier estado de sesión, dato de terminal o carga RPC pueda cruzar el
  relé; los carriles de medios sin cifrar permanecen cerrados.
- Los adjuntos del escritorio conservan la identidad y los metadatos del archivo a través del límite de
  sesión, con extracción acotada de imagen/PDF y normalización de medios compartida
  para las entradas del proveedor.
- La incorporación del escritorio y los textos de ajustes relacionados están localizados en todos los idiomas
  distribuidos, mientras la composición IME, el seguimiento de la transcripción virtual y los
  controles del modo rápido se comportan de forma coherente en paneles de larga duración.
- La recuperación de sesiones, la entrega de mensajes pendientes, la caché del catálogo de proveedores, la generación
  de títulos, las instantáneas de worktree y las métricas acotadas de runtime se ajustan
  en torno al servicio de sesiones unificado.
- La validación de versiones se divide en carriles paralelos, la compilación del escritorio se solapa con
  las puertas, los runtimes preparados se cachean y los paquetes de plataforma se suben a un único
  borrador oculto antes de la publicación atómica. Las dependencias solo del renderer ya no
  se duplican en el archivo del escritorio, lo que reduce el instalador de Windows en
  aproximadamente un tercio.

## v0.9.97 - 2026-08-07

- El protocolo de sesión 1 ahora lleva un índice de compatibilidad explícito, lo que permite que
  los clientes más nuevos rechacen daemons antiguos mientras los clientes antiguos pueden conectarse mediante la
  superficie de compatibilidad admitida sin pilas paralelas de engine/backend.
- Los flujos de escritorio, terminal, canal, OAuth y memoria ahora comparten el daemon de sesiones
  unificado de toda la máquina; los transportes, alternativas y adaptaciones de compatibilidad obsoletos
  de engine/backend se han eliminado de la línea de desarrollo.
- La propiedad de sesiones y las puertas de carga de herramientas ahora coordinan el trabajo paralelo de shell,
  patch, read, code-graph, memoria y canal con admisión justa,
  menos E/S duplicada y una cobertura más sólida de cancelación/recuperación.
- Se han ajustado el foco multipanel del escritorio, el arrastre de pestañas, el estado de revisión, las notificaciones, el
  nombrado de proveedores, los diagnósticos del actualizador y el empaquetado de actualizaciones de desarrollo,
  con pruebas de regresión ampliadas del renderer y del transporte de sesiones.
- Los comandos de reproducción de Terminal-Bench y la validación de costos ahora apuntan a la
  ejecución archivada exacta y fallan con claridad cuando falta un conjunto de pruebas solicitado.

## v0.9.96 - 2026-08-07

- La disciplina de versiones ahora exige que cada paquete de aplicación se suba previamente cuando
  cambia el protocolo de cable del engine, mantiene sincronizadas las versiones del workspace y
  publica esa identidad pendiente sin un segundo incremento accidental.
- Las superficies de desarrollo e instaladas siguen compartiendo el almacén existente de datos y
  autenticación; la disciplina de protocolo/versión evita el desfase del daemon con la misma versión
  sin ocultar credenciales tras un nuevo perfil.
- La validación de versiones ahora controla el empaquetado de plataformas y elimina una ejecución duplicada de
  code-graph, evitando cinco costosos trabajos de paquetes cuando falla una puerta específica.
- Los conflictos de protocolo del escritorio ahora explican la ruta de recuperación de actualizar/cerrar y volver a abrir
  en lugar de mostrar una excepción de transporte de sesión sin procesar.
- El daemon unificado de protocolo 1 elimina el host de sesión de escritorio duplicado,
  restaura el comportamiento de reconexión/resincronización del daemon y conserva el trabajo de herramientas completado
  a través de los límites de tiempo de espera y cancelación.

## v0.9.95 - 2026-08-06

- Un proceso global de la máquina es dueño de cada sesión en vivo, y la TUI del terminal más
  cada ventana de escritorio se conectan como vistas sobre un transporte HTTP+SSE en 127.0.0.1, de modo que
  no hay un rol de propietario/espectador que negociar entre superficies.
- Los prompts enviados ya no pueden perderse entre superficies. El envío de una vista del daemon
  mantiene su respuesta síncrona pero se reintenta hasta que el engine lo toma
  (y se reentrega tras un reinicio del daemon), el envío de un live-share es
  confirmado por el propietario y recurre al spool duradero cuando se rechaza o no
  se confirma, y la cola descarta un id de envío reentregado
  en lugar de publicar el mensaje dos veces.
- Edición entre clientes: reanudar una sesión que otra vista ya mantiene adopta
  ese engine en vivo en lugar de cargar una segunda copia, los fotogramas del engine se distribuyen a
  cada vista, y un engine solo termina con su ÚLTIMO espectador, de modo que un terminal y
  una ventana de escritorio pueden dirigir una sesión turno a turno.

## v0.9.94 - 2026-08-05

- La barra de pestañas del escritorio encoge las pestañas conjuntamente hacia los mínimos de activa/inactiva
  con todas las pestañas visibles en lugar de desplazarse, y los shells táctiles se contraen a una
  lista de conmutador de título + recuento.
- El markdown en streaming repara la cola en vivo (`**`, `` ` ``, `~~` sin cerrar) y
  limita el bloqueo de geometría del código delimitado a su propio fragmento, de modo que los encabezados, listas
  y negritas se formatean mientras el modelo aún escribe.
- La revisión de turno se movió a la línea de tiempo con desplazamiento (los diffs de turno viajan con
  el hilo), terminando con el desplazamiento de la pila del compositor al entrar en una sesión; los avisos de tono
  de advertencia ahora usan el par de estado ámbar en lugar del neutro.
- La banda de título nativa es transparente para que la barra de título DOM y los velos de los diálogos
  la atenúen directamente; el par ◀ ▶ de ciclo de paneles se retira (Alt+Izquierda/Derecha mantiene
  el ciclo de foco) y los diálogos de proyecto mantienen el reclamo de atenuación de la barra de título.
- La captura de la interfaz de escritorio maneja Nueva tarea y Configuración mediante Ctrl+N / Ctrl+,,
  fija el idioma de captura y comprueba el diseño estrecho de ajustes de 360px.
- Refinamientos del arnés de ventana de transcripción y jitter de la TUI, además de sondas de
  carreras de selección de sesión en el escritorio.

## v0.9.93 - 2026-08-04

- Auditoría de dependencias a cero en el núcleo y el escritorio: `npm audit fix` para
  fast-uri, ip-address, hono/@hono/node-server, undici raíz y
  brace-expansion; la anulación de undici anidado de discord.js elevada a 6.28.0;
  la anulación `^3.4.12` de `dompurify` del escritorio resuelve el lote de XSS de Monaco.
- Auditoría de funciones del README: sección del banco de trabajo de escritorio, detalle del subsistema de memoria,
  vinculación QR por relé, cron con horas de silencio y transcripción local con Whisper,
  sesiones de paneles en paralelo, asistente de incorporación.
- Discord: se eliminó el último comando de barra registrado (`/stop`); el arranque sigue
  borrando los conjuntos obsoletos de comandos globales/de servidor.
- Terminal-Bench 2.1: resultados corregidos, gráficos de comparación de reemplazo y
  scripts de reproducción/verificación.
- CI: Deploy es ahora el único punto de entrada de versiones (la cadena de suministro de tokens se integró,
  se eliminaron las puertas laterales de push de tags) con una puerta de changelog de versión.
- Versiones de paquetes unificadas en 0.9.92 (móvil/relé alineados) e historial del
  repositorio aplastado hasta una raíz limpia.

## v0.9.92 - 2026-08-02

- Versión base: paquete npm, instaladores de escritorio y recursos de la cadena de suministro nativa
  (runtime, patch, graph, token, runtime de voz).
